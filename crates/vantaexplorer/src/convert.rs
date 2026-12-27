//! "Convert to...": pictures written again in another format, at a quality, and smaller if asked.
//! Each new file goes beside its original, which is not touched, and Ctrl+Z takes the new ones
//! away. The work is done by the file operations (`OpKind::Convert`), one picture at a time.
//!
//! An HDR picture stays HDR in the formats that can hold it (AVIF, JPEG XL, PNG); for JPEG and
//! WebP it is tone mapped the way its thumbnail is. What the camera and photo programs wrote in
//! the file goes along.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use vanta_hdr::HdrImage;

/// The formats offered: how each is called, and its ending.
const FORMATS: [(&str, &str); 5] = [("AVIF", "avif"), ("JPEG XL", "jxl"), ("PNG", "png"), ("JPEG", "jpg"), ("WebP", "webp")];
/// The longest sides offered beside a number of one's own; none: as large as it is.
const SIDES: [Option<u32>; 6] = [None, Some(3840), Some(2560), Some(1920), Some(1280), Some(800)];
/// No picture is this large, and no encoder takes one.
const MAX_SIDE: u32 = 65535;

/// What to make of the pictures.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    /// One of `FORMATS`' endings.
    pub ext: String,
    /// 1 to 100; PNG loses nothing and has none.
    pub quality: u8,
    /// The longest side is to be at most this many pixels.
    pub longest: Option<u32>,
}

impl Default for Choice {
    fn default() -> Self {
        // The quality Vanta Viewer saves at.
        Choice { ext: "avif".into(), quality: 92, longest: None }
    }
}

impl Choice {
    fn file() -> Option<PathBuf> {
        if cfg!(test) {
            return None;
        }
        crate::model::state_dir().map(|d| d.join("convert.json"))
    }

    /// As last used.
    fn load() -> Self {
        let read = Self::file().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str::<Choice>(&t).ok());
        read.filter(|c| FORMATS.iter().any(|f| f.1 == c.ext) && (1..=100).contains(&c.quality)).unwrap_or_default()
    }

    fn save(&self) {
        if let (Some(p), Ok(text)) = (Self::file(), serde_json::to_string(self)) {
            let _ = std::fs::write(p, text);
        }
    }

    fn lossless(&self) -> bool {
        self.ext == "png"
    }
}

/// Whether "Convert to..." is offered on these: pictures, all of them.
pub fn convertible<'a>(paths: impl IntoIterator<Item = &'a Path>) -> bool {
    let mut any = false;
    for p in paths {
        if !vanta_hdr::decode::is_supported(p) || vanta_hdr::decode::is_video(p) {
            return false;
        }
        any = true;
    }
    any
}

/// Writes `from` again as `how` says, to `to`, whose ending is the format's.
pub fn write(from: &Path, to: &Path, how: &Choice) -> Result<(), String> {
    let mut img = vanta_hdr::decode_image(from, 0, 0).map_err(|e| e.to_string())?;
    if !img.valid() {
        return Err("it holds no picture".into());
    }
    if let Some(longest) = how.longest {
        img = vanta_hdr::fit::shrink_to(img, longest);
    }
    if img.hdr && !vanta_hdr::can_encode_extension(&how.ext, true) {
        img = tone_mapped(&img);
    }
    let notes = vanta_hdr::meta::read(from);
    let options = vanta_hdr::encode::Options {
        quality: how.quality,
        // WebP has both; the others make of 100 what they can.
        lossless: how.quality == 100,
        exif: notes.exif.as_deref(),
        xmp: notes.xmp.as_deref(),
        iptc: notes.iptc.as_deref(),
    };
    vanta_hdr::encode::encode_image_with(to, &img, Default::default(), 0, &options).map_err(|e| e.to_string())
}

/// An HDR picture as an SDR screen shows it.
fn tone_mapped(img: &HdrImage) -> HdrImage {
    let light: Vec<half::f16> = (0..=255u8).map(|v| half::f16::from_f32(vanta_hdr::color::srgb_eotf(v as f32 / 255.0))).collect();
    let mut rgba16f = Vec::with_capacity(img.rgba16f.len());
    for px in vanta_hdr::thumb::to_srgb8(img).as_chunks::<4>().0 {
        rgba16f.extend([light[px[0] as usize], light[px[1] as usize], light[px[2] as usize], half::f16::from_f32(px[3] as f32 / 255.0)]);
    }
    HdrImage { w: img.w, h: img.h, rgba16f, hdr: false, kind: vanta_hdr::HdrKind::Sdr, primaries: vanta_hdr::Primaries::Bt709, pages: 1 }
}

/// The rows the keys move between.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Format,
    Quality,
    Side,
}

/// The dialog.
pub struct Window {
    paths: Vec<PathBuf>,
    choice: Choice,
    /// The longest side as written; empty: as large as it is.
    side: String,
    row: Row,
}

pub enum Outcome {
    Open,
    Cancel,
    Convert(Vec<PathBuf>, Choice),
}

impl Window {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        let choice = Choice::load();
        let side = choice.longest.map(|s| s.to_string()).unwrap_or_default();
        Window { paths, choice, side, row: Row::Format }
    }

    /// The rows there are: PNG has no quality to choose.
    fn rows(&self) -> &'static [Row] {
        if self.choice.lossless() { &[Row::Format, Row::Side] } else { &[Row::Format, Row::Quality, Row::Side] }
    }

    fn move_row(&mut self, by: isize) {
        let rows = self.rows();
        let at = rows.iter().position(|r| *r == self.row).unwrap_or(0) as isize;
        self.row = rows[(at + by).rem_euclid(rows.len() as isize) as usize];
    }

    /// Left or Right on the row the keys are on; `far` with Shift.
    fn step(&mut self, by: isize, far: bool) {
        let along = |at: usize, len: usize| (at as isize + by).clamp(0, len as isize - 1) as usize;
        match self.row {
            Row::Format => {
                let at = FORMATS.iter().position(|f| f.1 == self.choice.ext).unwrap_or(0);
                self.choice.ext = FORMATS[along(at, FORMATS.len())].1.into();
            }
            Row::Quality => {
                let by = if far { by * 10 } else { by };
                self.choice.quality = (self.choice.quality as isize + by).clamp(1, 100) as u8;
            }
            Row::Side => {
                let now = self.longest();
                // From a number of one's own, to the nearest offered on that side.
                let at = SIDES.iter().position(|s| *s == now).map(|at| along(at, SIDES.len())).unwrap_or_else(|| {
                    let smaller = SIDES.iter().position(|s| s.is_some_and(|s| s < now.unwrap_or(0))).unwrap_or(SIDES.len());
                    if by > 0 { smaller.min(SIDES.len() - 1) } else { smaller.saturating_sub(1) }
                });
                self.side = SIDES[at].map(|s| s.to_string()).unwrap_or_default();
            }
        }
    }

    fn longest(&self) -> Option<u32> {
        self.side.parse::<u32>().ok().filter(|s| *s > 0).map(|s| s.min(MAX_SIDE))
    }

    fn done(&mut self) -> Outcome {
        self.choice.longest = self.longest();
        self.choice.save();
        Outcome::Convert(std::mem::take(&mut self.paths), self.choice.clone())
    }

    /// How many of them are HDR, as far as their headers have been read.
    fn hdr(&self) -> usize {
        // Only the first ones: enough to say what happens to them.
        let read = |p: &&PathBuf| {
            let stamp = crate::probe::stamp(std::fs::metadata(p).and_then(|m| m.modified()).ok());
            matches!(crate::probe::get(p, crate::probe::Kind::Color, stamp), Some(crate::probe::Value::Color(c)) if c.is_hdr())
        };
        self.paths.iter().take(50).filter(read).count()
    }

    pub fn show(&mut self, ctx: &egui::Context, theme: &crate::browser::Theme) -> Outcome {
        use egui::{Key, Modifiers};
        // Taken before the field sees them: the arrows and Tab move between and along the rows
        // wherever the focus is.
        let (rows, along, far, enter, escape) = ctx.input_mut(|i| {
            let mut key = |m, k| i.consume_key(m, k) as isize;
            let back = key(Modifiers::SHIFT, Key::Tab);
            let far = key(Modifiers::SHIFT, Key::ArrowRight) - key(Modifiers::SHIFT, Key::ArrowLeft);
            let rows = key(Modifiers::NONE, Key::ArrowDown) + key(Modifiers::NONE, Key::Tab) - key(Modifiers::NONE, Key::ArrowUp) - back;
            let along = key(Modifiers::NONE, Key::ArrowRight) - key(Modifiers::NONE, Key::ArrowLeft);
            (rows, along, far, key(Modifiers::NONE, Key::Enter) > 0, key(Modifiers::NONE, Key::Escape) > 0)
        });
        // egui moves its focus with the same keys, to whatever comes first; only the field for a
        // side of one's own may have it.
        ctx.memory_mut(|m| {
            m.move_focus(egui::FocusDirection::None);
            m.focused().filter(|f| *f != egui::Id::new("convert-side")).into_iter().for_each(|f| m.surrender_focus(f));
        });
        if escape {
            return Outcome::Cancel;
        }
        if rows != 0 {
            self.move_row(rows);
        }
        if along + far != 0 {
            self.step((along + far).signum(), far != 0);
        }
        if enter {
            return self.done();
        }

        let mut outcome = Outcome::Open;
        let title = match self.paths.as_slice() {
            [one] => format!("Convert {}", one.file_name().unwrap_or_default().to_string_lossy()),
            many => format!("Convert {} pictures", many.len()),
        };
        egui::Window::new(title)
            .id(egui::Id::new("convert"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(440.0);
                let weak = ui.visuals().weak_text_color();
                // Each row's name, brighter with a mark beside it on the row the keys are on.
                let name = |ui: &mut egui::Ui, on: bool, text: &str| {
                    let r = ui.label(egui::RichText::new(text).color(if on { theme.accent_text } else { weak }));
                    if on {
                        let x = r.rect.min.x - 6.0;
                        ui.painter().vline(x, r.rect.y_range(), egui::Stroke::new(2.0, theme.accent));
                    }
                };
                egui::Frame::new().inner_margin(egui::Margin { left: 8, ..Default::default() }).show(ui, |ui| {
                    egui::Grid::new("convert-grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                        name(ui, self.row == Row::Format, "Format");
                        ui.horizontal(|ui| {
                            for (label, ext) in FORMATS {
                                if crate::browser::selectable(ui, self.choice.ext == ext, label).clicked() {
                                    self.choice.ext = ext.into();
                                    self.row = Row::Format;
                                }
                            }
                        });
                        ui.end_row();

                        name(ui, self.row == Row::Quality, "Quality");
                        if self.choice.lossless() {
                            ui.weak("PNG loses nothing");
                        } else {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().slider_width = 220.0;
                                let r = ui.add(egui::Slider::new(&mut self.choice.quality, 1..=100).show_value(false));
                                if r.changed() || r.clicked() {
                                    self.row = Row::Quality;
                                    r.surrender_focus();
                                }
                                ui.label(self.choice.quality.to_string());
                            });
                        }
                        ui.end_row();

                        name(ui, self.row == Row::Side, "Longest side");
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                for side in SIDES {
                                    let label = side.map_or_else(|| "As it is".to_string(), |s| s.to_string());
                                    if crate::browser::selectable(ui, self.longest() == side, label).clicked() {
                                        self.side = side.map(|s| s.to_string()).unwrap_or_default();
                                        self.row = Row::Side;
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                let field = egui::TextEdit::singleline(&mut self.side).id(egui::Id::new("convert-side")).hint_text("or write it").desired_width(80.0).char_limit(5);
                                let r = ui.add(field);
                                self.side.retain(|c| c.is_ascii_digit());
                                if r.clicked() || (r.changed() && r.has_focus()) {
                                    self.row = Row::Side;
                                } else if self.row == Row::Side {
                                    r.request_focus();
                                } else if r.has_focus() {
                                    r.surrender_focus();
                                }
                                ui.weak("pixels; a smaller picture is left as it is");
                            });
                        });
                        ui.end_row();
                    });
                });
                ui.add_space(6.0);
                let hdr = self.hdr();
                if hdr > 0 {
                    let kept = vanta_hdr::can_encode_extension(&self.choice.ext, true);
                    ui.weak(match (self.paths.len(), kept) {
                        (1, true) => "The picture is HDR, and stays so in this format.".to_string(),
                        (1, false) => "The picture is HDR; this format is not, so it is tone mapped.".to_string(),
                        (_, true) => format!("{hdr} of them are HDR, and stay so in this format."),
                        (_, false) => format!("{hdr} of them are HDR; this format is not, so they are tone mapped."),
                    });
                }
                ui.weak(if self.paths.len() == 1 { "Saved beside the original, which stays as it is." } else { "Saved beside the originals, which stay as they are." });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(egui::RichText::new("Convert").color(theme.accent_text)).on_hover_text("Enter").clicked() {
                        outcome = self.done();
                    }
                    if ui.button("Cancel").on_hover_text("Escape").clicked() {
                        outcome = Outcome::Cancel;
                    }
                    ui.weak("Up and Down, then Left and Right");
                });
            });
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture whose brightest is `peak` (1.0 = SDR white), its left half clear when `clear`.
    fn picture(w: u32, h: u32, peak: f32, clear: bool) -> HdrImage {
        let hdr = peak > 1.0;
        let px = |i: u32| {
            let (x, y) = (i % w, i / w);
            [x as f32 / w as f32 * peak, y as f32 / h as f32 * peak, 0.5 * peak, if clear && x < w / 2 { 0.0 } else { 1.0 }].map(half::f16::from_f32)
        };
        let (kind, primaries) = if hdr { (vanta_hdr::HdrKind::Pq, vanta_hdr::Primaries::Bt2020) } else { (vanta_hdr::HdrKind::Sdr, vanta_hdr::Primaries::Bt709) };
        HdrImage { w, h, rgba16f: (0..w * h).flat_map(px).collect(), hdr, kind, primaries, pages: 1 }
    }

    #[test]
    fn every_format_is_written_and_reads_back() {
        let dir = std::env::temp_dir().join(format!("vx-convert-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, peak) in [("sdr", 1.0), ("hdr", 4.0)] {
            let from = dir.join(format!("{name}.png"));
            vanta_hdr::encode_image(&from, &picture(64, 40, peak, false), Default::default(), 0, 100).unwrap();
            for (_, ext) in FORMATS {
                let to = dir.join(format!("{name}-new.{ext}"));
                write(&from, &to, &Choice { ext: ext.into(), quality: 90, longest: Some(32) }).unwrap_or_else(|e| panic!("{name} to {ext}: {e}"));
                let back = vanta_hdr::decode_image(&to, 0, 0).unwrap();
                assert_eq!((back.w, back.h), (32, 20), "{name} to {ext}");
                assert_eq!(back.hdr, name == "hdr" && !matches!(ext, "jpg" | "webp"), "{name} to {ext}");
            }
        }
        // What can be seen through still can, and does not gain a dark edge where it ends.
        let from = dir.join("clear.png");
        vanta_hdr::encode_image(&from, &picture(64, 40, 1.0, true), Default::default(), 0, 100).unwrap();
        let to = dir.join("clear.webp");
        write(&from, &to, &Choice { ext: "webp".into(), quality: 100, longest: Some(16) }).unwrap();
        let back = vanta_hdr::decode_image(&to, 0, 0).unwrap();
        assert!(back.rgba16f[3].to_f32() < 0.01 && back.rgba16f[15 * 4 + 3].to_f32() > 0.99);
        assert!(write(&dir.join("nothing.png"), &to, &Choice::default()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn step(ctx: &egui::Context, w: &mut Window, events: Vec<egui::Event>) -> Outcome {
        let theme = crate::browser::Theme::from_config(&crate::config::Config::default());
        let mut out = Outcome::Open;
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))), events, ..Default::default() };
        let _ = ctx.run_ui(input, |ui| out = w.show(ui.ctx(), &theme));
        out
    }

    /// Format, quality and a side of one's own, with the keys alone.
    #[test]
    fn the_dialog_works_with_the_keys() {
        use egui::{Event, Key, Modifiers};
        let ctx = egui::Context::default();
        let key = |key: Key, modifiers: Modifiers| vec![Event::ModifiersChanged(modifiers), Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }];
        let none = Modifiers::NONE;
        let mut w = Window::new(vec!["/a/b.png".into()]);
        step(&ctx, &mut w, vec![]);
        for _ in 0..3 {
            step(&ctx, &mut w, key(Key::ArrowRight, none));
        }
        assert_eq!(w.choice.ext, "jpg");
        step(&ctx, &mut w, key(Key::ArrowDown, none));
        step(&ctx, &mut w, key(Key::ArrowLeft, Modifiers::SHIFT));
        step(&ctx, &mut w, key(Key::ArrowLeft, none));
        assert_eq!(w.choice.quality, 81);
        step(&ctx, &mut w, key(Key::Tab, none));
        assert_eq!(w.row, Row::Side);
        // A frame for the field to get the focus; then the digits go there.
        step(&ctx, &mut w, vec![Event::ModifiersChanged(none)]);
        step(&ctx, &mut w, vec![Event::Text("2000".into())]);
        assert_eq!(w.side, "2000");
        let Outcome::Convert(paths, choice) = step(&ctx, &mut w, key(Key::Enter, none)) else { panic!("not converted") };
        assert_eq!(paths, [PathBuf::from("/a/b.png")]);
        assert_eq!(choice, Choice { ext: "jpg".into(), quality: 81, longest: Some(2000) });

        assert!(matches!(step(&ctx, &mut Window::new(vec!["/a/b.png".into()]), key(Key::Escape, none)), Outcome::Cancel));
    }

    #[test]
    fn the_sides_are_gone_along_from_a_number_of_ones_own() {
        let mut w = Window { row: Row::Side, side: "2000".into(), ..Window::new(vec![]) };
        w.step(1, false);
        assert_eq!(w.side, "1920");
        w.side = "2000".into();
        w.step(-1, false);
        assert_eq!(w.side, "2560");
        for _ in 0..9 {
            w.step(-1, false);
        }
        assert_eq!(w.longest(), None);
        // PNG has no quality row to land on.
        let mut w = Window { choice: Choice { ext: "png".into(), ..Default::default() }, ..Window::new(vec![]) };
        w.move_row(1);
        assert_eq!(w.row, Row::Side);
    }

    #[test]
    fn pictures_are_offered_it() {
        assert!(convertible([Path::new("/a/b.CR3"), Path::new("/a/c.webp")]));
        assert!(!convertible([Path::new("/a/b.png"), Path::new("/a/c.mp4")]) && !convertible([Path::new("/a/b.txt")]));
        assert!(!convertible(std::iter::empty::<&Path>()));
    }
}
