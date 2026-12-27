//! Explorer's settings: `~/.config/vanta/explorer.jsonc` over the shared palette in
//! `colors.jsonc`, with `explorer.local.jsonc` over both (see `vanta_config::layers`). The
//! appearance comes out as a `Config`, the behavior (date format, terminal, icon themes) as
//! `settings::Settings`; both are read from the same layered files and reloaded together.
//!
//! Reloading polls the files rather than watching them, which is deliberate: theme switchers
//! commonly work by moving a symlink, and an inotify watch dies silently on the old target when
//! that happens (see `vanta_config::watch`).

use std::time::{Duration, Instant};

use serde::Deserialize;
use vanta_config::hypr::SdrWhite;
use vanta_config::palette::{Colors, Palette};
use vanta_config::{layers, Color};

use crate::settings::Settings;

const POLL_INTERVAL: Duration = Duration::from_millis(500);

pub const DEFAULT_CONFIG: &str = r##"// Vanta Explorer (JSONC: comments and trailing commas are fine).
//
// Colors and font come from colors.jsonc, shared by every Vanta app. Written here, they apply
// to Explorer alone. Behavior (date format, terminal, icon themes) belongs to this machine and
// is in explorer.local.jsonc. Where the interface puts SDR white on an HDR screen is shared by
// every Vanta app, in display.jsonc. Changes are picked up within a second, without a restart.
//
// Lines starting with // are options left at their default: remove the // to use one.
{
  // "color": {
  //   // Window background: "#rrggbb", or "#aarrggbb" where the alpha makes the window
  //   // translucent and the compositor blurs what is behind it. Content and text stay opaque.
  //   "background": "#d1000000",
  //   "text": "#bd97f7",
  //   "accent": "#bd97f7",
  //   // The folders in Explorer's own icons. Unset: the accent.
  //   "folder": "#bd97f7",
  // },
  // Resolved through fontconfig; "sans-serif" asks for the system's own.
  // "font": {
  //   "family": "Poppins",
  //   "size": 15,
  // },
}
"##;

/// Written on first start next to it.
pub const DEFAULT_LOCAL: &str = r##"// Vanta Explorer, this machine only: kept when the theme changes.
//
// Lines starting with // are options left at their default: remove the // to use one.
{
  // Date/time format for the Modified column, strftime-style. For example:
  //   "%Y-%m-%d %H:%M"  ->  2026-08-22 21:30  (ISO 8601)
  //   "%d-%m-%Y %H:%M"  ->  22-08-2026 21:30
  //   "%m/%d/%Y %I:%M %p" -> 08/22/2026 09:30 PM
  // Always an absolute date, no "3 d ago".
  // "dateFormat": "%Y-%m-%d %H:%M",

  // "Open Terminal Here" (context menu, or F4). The program, and the arguments it is
  // started with; "{dir}" is replaced by the folder. Terminals disagree on the flag:
  //   kitty      ["--directory", "{dir}"]
  //   foot       ["--working-directory", "{dir}"]
  //   alacritty  ["--working-directory", "{dir}"]
  //   wezterm    ["start", "--cwd", "{dir}"]
  // The process is also started WITH that folder as its working directory, so a terminal
  // that takes no flag at all works with "terminalArgs": [].
  // Empty: $TERMINAL, else the first known terminal installed, with its own flag.
  // "terminal": "",
  // "terminalArgs": [],

  // Icon themes to look in, best first. Empty: Explorer's own icons, Vanta Round (outline
  // folders, file types and drives, the folders in the accent or color.folder), then the
  // desktop's theme for anything they lack. A theme with square corners (shape.cornerRadius 0)
  // gets Vanta Sharp instead, the same icons with sharp corners; name either to keep it.
  // "vanta-breeze" (Breeze's full folders in the accent, with Breeze's file types and drives) or
  // a theme such as "breeze-dark" gives full folders.
  // "desktop" stands for the desktop's own theme (GTK, KDE or GNOME setting), followed when it
  // changes: ["desktop"] uses the desktop's icons only. Name a theme yourself and the last one
  // should stay "hicolor", which every desktop ships. A theme that is repainted in place (some
  // desktops recolor their icons when the look changes) is picked up live.
  // "iconThemes": [],

  // A copy keeps the original's modification date, as cp -a, Dolphin and Nautilus do, so
  // sorting by date still says when a photo was taken. false: a copy is dated when it was
  // made. A move always keeps the date.
  // "keepDates": true,

  // Days after which what is in the trash is deleted for good, on every drive: looked at when a
  // window opens and every hour after that. Nothing asks first and nothing brings it back.
  // 0: only you empty the trash.
  // "trashMaxAge": 0,

  // Folders before files, whichever column the list is sorted by. false: folders sort in
  // among the files, by name, size or date like everything else.
  // "foldersFirst": true,

  // Document previews on a dark theme: dark pages with light text, the document's colors turned
  // round with their hue kept (dark blue text is light blue). "documents": Word and Writer
  // documents, their pictures as they are. "all": PDFs too, whose pages are pictures, so photos
  // in them are turned as well. "off": pages as they print. "Dark pages" under the preview
  // switches it off for a look at the real thing. A light theme always shows pages as they are.
  // "darkPages": "off",

  // List, tree or grid, and its size, remembered for each folder: Pictures can stay a grid
  // while everything else is a list. Right-click a folder, Folder view, to use its view in its
  // subfolders too or for every folder. "pane": each pane keeps one view, whatever it shows.
  // "viewPer": "folder",

  // Numbers in spreadsheet previews (1,234.56 or 1.234,56) follow this locale, e.g. "da_DK" or
  // "de_CH". Empty: the system's (LC_NUMERIC). Calc sheets (.ods) keep the text LibreOffice
  // saved them with.
  // "numberLocale": "",

  // Motion that shows where you went: into a folder its list slides in from the right and
  // pushes the old one out to the left, out of it the other way; a jump somewhere else fades
  // over. A folder opened in the tree unfolds, its rows fading in as the ones below glide down,
  // and folds away again when closed. The marking moved by the keys glides to its new place, in
  // the list, the sidebar, menus, the palette and dialogs. Quick, and never in the way: what you
  // move to takes clicks and keys from the first frame. false: no motion.
  // "animations": true,

  // More columns in the list, after Name, Size and Modified. Free (read with the folder):
  // "type", "extension", "created", "accessed", "permissions", "owner", "group", "target"
  // (where a link points). Read from the files in the background as they come into view:
  // "items" (in a folder), "dimensions" (images and video), "duration" (video and audio),
  // "color" (images and video: PQ, HLG, Linear, SDR or Gain map, the primaries, and the peak in
  // nits when the file says it; HDR in the accent), "pages" (PDF), "git" (the file's state in
  // its repository). "usage": a bar for each entry's share of the folder, with folderSizes
  // below. "comment": the comment written in Properties, or in Dolphin (`user.xdg.comment`).
  // Right-click a title to tick columns on and off, kept until this setting is changed. Drag a title to move its column; when the
  // columns are wider than the pane, the list scrolls sideways (Shift and the wheel). The trash
  // shows where each item came from and when it was trashed by itself. [] for Name, Size and
  // Modified alone.
  // "columns": ["type"],

  // Folders' sizes in the Size column, everything inside them added up in the background, so
  // sorting by size puts the biggest folders first. Until a folder has been added up, what it
  // held last time is shown with a ~ before it.
  // "folderSizes": false,

  // Column widths. "auto": each column as narrow as what the folder shows in it lets it be,
  // the whole text showing up to a generous limit, and Name taking the room left. One you drag
  // keeps that width in that folder; a double click on its edge makes it automatic again.
  // "manual": the widths you drag, the same in every folder; a double click fits the column
  // to the folder. Drag a column's title to move it; Name stays first.
  // "columnWidths": "auto",

  // With "auto" widths, Name is as narrow as its names let it be and the other columns stand
  // right after it, so a row is easy to follow to its size and date. true: Name takes the room
  // left in the pane, the other columns at its right edge.
  // "nameFills": false,

  // Name stays where it is when the list is wider than the pane and scrolls sideways
  // (Shift with the wheel), the other columns passing under it. false: Name scrolls with them,
  // as in Windows Explorer, Finder and Dolphin.
  // "freezeName": false,

  // Tint every second row in the list view so a wide row is easier to follow across columns.
  // false: plain background on every row.
  // "alternatingRows": true,

  // Actions of your own in the right-click menu, under Actions. Each has a "name", a
  // "command" and what it is "on". The command is the program and its arguments, in which
  //   {file}  the item's path      {name}  its name     {stem}  its name without extension
  //   {ext}   its extension        {dir}   the folder it is in
  //   {files} every marked item: the command runs once with all of them (an argument that is
  //           "{files}" alone becomes one argument each); without it, once for each item.
  // Written as one string instead of a list, the command is run by sh -c, the paths quoted, so
  // pipes and && work. "on": extensions ("jpg"), "file", "folder", or "here" for the menu of
  // the folder itself (right-click its background, where {file} and {dir} are that folder).
  // Left out: any marked files or folders. It runs in the background in the item's folder; a
  // line says when it is done, or why it failed. For example:
  //   { "name": "Shrink to 1920 px", "command": ["magick", "{file}", "-resize", "1920x1920>",
  //     "{dir}/{stem}-1920.{ext}"], "on": ["jpg", "jpeg", "png", "webp"] },
  //   { "name": "Compare", "command": ["meld", "{files}"] },
  //   { "name": "Checksums", "command": "sha256sum -- {files} > SHA256SUMS", "on": ["file"] },
  // "actions": [],

  // Keys of your own: a command by its name in the palette (Ctrl+Shift+P), or one of your
  // actions by its name, and its key or a list of keys. They take the place of its own keys;
  // "" takes its key away. A key goes with Ctrl or Alt, or is F1 to F12, Delete or Insert.
  // Set them in Settings, under Keys, or with Ctrl+Enter on a command in the palette. E.g.:
  //   "Close tab": ["Ctrl+W", "Ctrl+F4"], "Terminal in this folder": "Ctrl+Alt+Enter",
  //   "Shrink to 1920 px": "Alt+S", "Split side by side": "",
  // "keys": {},
}
"##;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Font {
    pub family: String,
    pub size: f32,
}

impl Default for Font {
    fn default() -> Self {
        Self {
            family: "Poppins".into(),
            size: 15.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct Ui {
    /// Follow Hyprland's sdrBrightness/sdrSaturation instead of the fixed values below.
    pub match_desktop: bool,
    pub nits: f32,
    pub saturation: f32,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            match_desktop: true,
            nits: 203.0,
            saturation: 1.0,
        }
    }
}

/// The appearance, colors as `#aarrggbb`.
#[derive(Debug, Clone)]
pub struct Config {
    pub background: String,
    pub text: String,
    pub accent: String,
    /// `color.folder`, else the accent: the folders in Explorer's own icons.
    pub folder: String,
    /// The palette's colors as read: what egui's own widgets are made from (see
    /// `vanta_ui::theme::visuals`), and the error color.
    pub colors: Colors,
    /// The palette's band (`rainbow.stops`), when the files write one: the disk map's colors.
    /// Empty when they do not, and the map takes every hue in turn.
    pub map_stops: Vec<Color>,
    pub font: Font,
    pub ui: Ui,
    /// The theme's corners are square (`shape.cornerRadius` 0): Vanta Sharp is the default icons.
    pub square: bool,
}

/// Explorer's own starting point, as the Vanta theme has it: the shared palette on a black window
/// that lets a little of the desktop through (82 %, which the compositor blurs), in a slightly
/// smaller type.
fn default_palette() -> Palette {
    let mut p = Palette::default();
    p.color.background = Color::rgba(0, 0, 0, 0xd1);
    p.font.size = 15.0;
    p
}

/// `#aarrggbb`, the form `parse_hex` reads back.
fn hex(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}{:02x}", c.a, c.r, c.g, c.b)
}

impl Default for Config {
    fn default() -> Self {
        Config::from_value(&serde_json::Value::Null)
    }
}

impl Config {
    /// The appearance from the layered files, defaults for whatever they leave out.
    pub fn from_value(root: &serde_json::Value) -> Self {
        let mut p = default_palette();
        p.apply(root);
        let ui = match layers::sdr_white_for(root) {
            SdrWhite::Desktop => Ui { match_desktop: true, ..Ui::default() },
            SdrWhite::Nits(n) => Ui { match_desktop: false, nits: n, saturation: 1.0 },
        };
        Config {
            background: hex(p.color.background),
            text: hex(p.color.text),
            accent: hex(p.color.accent),
            folder: root
                .pointer("/color/folder")
                .and_then(|v| v.as_str())
                .and_then(Color::parse)
                .map_or_else(|| hex(p.color.accent), hex),
            colors: p.color,
            map_stops: if root.pointer("/rainbow/stops").is_some() { p.rainbow.stops.clone() } else { Vec::new() },
            font: Font { family: p.font.family, size: p.font.size },
            ui,
            square: p.shape.corner_radius <= 0.0,
        }
    }

    /// Straight (non-premultiplied) linear RGB plus alpha.
    pub fn background_linear(&self) -> [f32; 4] {
        parse_hex(&self.background).unwrap_or([0.0, 0.0, 0.0, 1.0])
    }

    /// windows-scRGB has 1.0 = 80 nits, so UI white at `nits` needs this multiplier.
    pub fn ui_scale_hdr(&self) -> f32 {
        self.ui.nits / 80.0
    }
}

/// Appearance and behavior, from the files as they are now. Written with their commented
/// defaults on first run.
pub fn load() -> (Config, Settings) {
    layers::seed_app("explorer", DEFAULT_CONFIG, DEFAULT_LOCAL);
    let loaded = layers::load("explorer");
    for e in &loaded.errors {
        log::warn!("{e}");
    }
    (Config::from_value(&loaded.value), Settings::from_value(&loaded.value))
}

/// Notices a change to any of the files (a theme switch included) and reads
/// them again.
pub struct Watcher {
    last_check: Instant,
    stamp: vanta_config::watch::Stamp,
}

impl Watcher {
    pub fn new() -> Self {
        Self { last_check: Instant::now(), stamp: layers::stamp("explorer") }
    }

    pub fn poll(&mut self) -> Option<(Config, Settings)> {
        // The settings window just wrote: read at once, so the change shows behind it.
        if self.last_check.elapsed() < POLL_INTERVAL && !crate::settings_file::take_written() {
            return None;
        }
        self.last_check = Instant::now();
        if !self.stamp.changed() {
            return None;
        }
        log::info!("config reloaded");
        Some(load())
    }
}

/// "#rrggbb" / "#aarrggbb" -> straight linear RGBA.
fn parse_hex(s: &str) -> Option<[f32; 4]> {
    let h = s.trim().strip_prefix('#')?;
    let (a, r, g, b) = match h.len() {
        6 => (
            255u8,
            u8::from_str_radix(&h[0..2], 16).ok()?,
            u8::from_str_radix(&h[2..4], 16).ok()?,
            u8::from_str_radix(&h[4..6], 16).ok()?,
        ),
        8 => (
            u8::from_str_radix(&h[0..2], 16).ok()?,
            u8::from_str_radix(&h[2..4], 16).ok()?,
            u8::from_str_radix(&h[4..6], 16).ok()?,
            u8::from_str_radix(&h[6..8], 16).ok()?,
        ),
        _ => return None,
    };
    Some([
        srgb_to_linear(r),
        srgb_to_linear(g),
        srgb_to_linear(b),
        a as f32 / 255.0,
    ])
}

fn srgb_to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Same formula as applySaturation() in composite.frag. The background is a clear value
/// rather than a sampled texture, so it needs the CPU-side equivalent, otherwise the chrome
/// and the backdrop drift apart as soon as ui.saturation leaves 1.0.
pub fn apply_saturation(rgb: [f32; 3], s: f32) -> [f32; 3] {
    let l = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    [
        l + (rgb[0] - l) * s,
        l + (rgb[1] - l) * s,
        l + (rgb[2] - l) * s,
    ]
}

/// sRGB OETF, for when the swapchain is a plain UNORM and we must encode ourselves.
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.max(0.0).powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The defaults are written on first run, so if they do not parse, the app is broken for
    /// everyone who has never configured it. That is the one config failure nobody can work
    /// around, and it would only show up on someone else's machine.
    #[test]
    fn default_config_parses() {
        let mut v = vanta_config::jsonc::parse(&vanta_config::jsonc::uncommented(DEFAULT_CONFIG)).expect("DEFAULT_CONFIG must parse; first run writes it verbatim");
        layers::merge(&mut v, vanta_config::jsonc::parse(&vanta_config::jsonc::uncommented(DEFAULT_LOCAL)).expect("DEFAULT_LOCAL must parse"));
        let cfg = Config::from_value(&v);
        let bg = cfg.background_linear();
        assert_eq!(&bg[..3], &[0.0, 0.0, 0.0], "black by default");
        assert!((bg[3] - 0xd1 as f32 / 255.0).abs() < 1e-6, "and translucent, as the Vanta theme has it");
        assert!(cfg.font.size > 0.0);
        assert_eq!(Settings::from_value(&v).date_format, Settings::default().date_format);
    }

    /// Colors are hand-edited, so a typo must degrade rather than crash.
    #[test]
    fn bad_colour_falls_back() {
        let v = vanta_config::jsonc::parse(r#"{ "color": { "background": "not a colour" } }"#).unwrap();
        let bg = Config::from_value(&v).background_linear();
        assert!(bg.iter().all(|c| c.is_finite()));
    }

    #[test]
    fn a_translucent_background_keeps_its_alpha() {
        let v = vanta_config::jsonc::parse(r##"{ "color": { "background": "#cc101014" } }"##).unwrap();
        let bg = Config::from_value(&v).background_linear();
        assert!((bg[3] - 0.8).abs() < 0.01);
    }

    /// `docs/config.md` shows the files this writes on first run word for word; a change here
    /// has to be made there too.
    #[test]
    fn the_reference_shows_what_is_written_on_first_run() {
        let doc = include_str!("../../../docs/config.md");
        assert!(doc.contains(DEFAULT_CONFIG.trim_end()), "docs/config.md no longer shows DEFAULT_CONFIG as the code writes it");
        assert!(doc.contains(DEFAULT_LOCAL.trim_end()), "docs/config.md no longer shows DEFAULT_LOCAL as the code writes it");
    }

    /// The files written on first run set nothing: every option in them is commented out with
    /// its built-in default. Turned on all together they must give exactly what Explorer has
    /// with nothing set, or a file would show a default it does not have.
    #[test]
    fn every_commented_option_is_the_default() {
        let on = |t: &str| vanta_config::jsonc::parse(&vanta_config::jsonc::uncommented(t)).unwrap();
        let mut v = on(DEFAULT_CONFIG);
        layers::merge(&mut v, on(DEFAULT_LOCAL));
        assert_eq!(format!("{:?}", Config::from_value(&v)), format!("{:?}", Config::from_value(&serde_json::json!({}))));
    }
}
