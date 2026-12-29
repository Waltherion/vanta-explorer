//! Icon pipeline: freedesktop lookup -> resvg rasterization at PHYSICAL pixel size (or, for a
//! theme drawn in PNG, the bitmap scaled to it) -> egui texture cache.
//!
//! Two load-bearing rules:
//! - Always rasterize at `logical_size * pixels_per_point` (fractional scales such as 1.25
//!   included; scaling a bitmap afterwards is what makes icons soft). Cache key includes the px size.
//! - Resolution consults an override layer BEFORE the MIME lookup, that is the hook the
//!   per-drive icon picker and any future per-item icons plug into.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Explorer's own icons: the folders, file types and drives of Breeze Dark, installed with it as
/// an icon theme of this name (Vanta Breeze). Its folders are painted in the folder color
/// (`paint_own`). Under the Vanta themes it gives what they do not draw themselves.
pub const OWN_THEME: &str = "vanta-breeze";

/// What `OWN_THEME` was called before, in an `iconThemes` setting written then.
const OLD_OWN_THEME: &str = "vantaexplorer";

/// The icons Explorer is drawn with when nothing else is set: Vanta Round, outline icons with
/// folders in the folder color. Vanta Sharp comes with it too. They hold folders (and, for the
/// sidebar, the same symbols without a folder, `-symbolic`), file types and drives; everything
/// else is `OWN_THEME`'s, which they inherit.
pub const DEFAULT_THEME: &str = "vanta-round";

/// The default instead of Vanta Round when the theme's corners are square (`cornerRadius` 0).
pub const SQUARE_THEME: &str = "vanta-sharp";

/// Vanta Round and Sharp: icons in `currentColor`, a folder with its symbol and a drive all
/// `ColorScheme-Accent`, in one color. A file type is in one
/// color of its own, written in, and does not follow the theme.
/// Vanta Breeze is named like them but is Breeze, drawn and painted as Breeze.
fn is_vanta(theme: &str) -> bool {
    theme.starts_with("vanta-") && theme != OWN_THEME
}

/// The entry in the `iconThemes` setting that stands for the desktop's own icon theme.
const DESKTOP: &str = "desktop";

/// The themes to look in, from the `iconThemes` setting, and whether one of them is the
/// desktop's (which can change while Explorer runs). Empty means Explorer's own icons, with the
/// desktop's theme behind them for anything they do not have. Without its own icons installed
/// (run from a build tree), that leaves the desktop's. Explorer's own are Vanta Round, or Vanta
/// Sharp when the theme's corners are `square`.
fn resolve(setting: &[String], square: bool) -> (Vec<String>, bool) {
    let default = [if square { SQUARE_THEME } else { DEFAULT_THEME }.to_string(), DESKTOP.to_string()];
    let names = if setting.is_empty() { &default[..] } else { setting };
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let name = if name == OLD_OWN_THEME { &OWN_THEME.to_string() } else { name };
        let expanded = if name == DESKTOP {
            desktop_themes()
        } else if is_vanta(name) {
            // What it does not draw itself comes from Explorer's own icons, before any other theme's.
            vec![name.clone(), OWN_THEME.to_string()]
        } else {
            vec![name.clone()]
        };
        for t in expanded {
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    (out, names.iter().any(|n| n == DESKTOP))
}

/// The desktop's own theme, then the common themes that are installed, then hicolor. The common
/// ones are there for an icon the desktop's theme does not have, so a theme with gaps never
/// leaves a file without an icon.
fn desktop_themes() -> Vec<String> {
    let mut out = vec![vanta_config::icon_theme::desktop()];
    for t in vanta_config::icon_theme::fallbacks().into_iter().chain(["hicolor".to_string()]) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// How often the desktop's icon theme is asked for again, when the settings leave it to the
/// desktop. A desktop may change it a moment after the colors (Omarchy does, once the new
/// theme is in place), so the config reload alone would catch the old one.
const DESKTOP_THEME_CHECK: Duration = Duration::from_secs(2);

pub struct IconCache {
    /// Keyed by (icon name, pixel size, size looked up). The last belongs in the key: the same
    /// name at the same size resolves to DIFFERENT files depending on it.
    textures: HashMap<(String, u32, Option<u16>), Option<egui::TextureHandle>>,
    mime_db: xdg_mime::SharedMimeInfo,
    /// Per-item icon-name overrides, keyed by canonical path. Consulted before MIME.
    overrides: HashMap<PathBuf, String>,
    /// Icon themes to look in, best first, from the settings.
    themes: Vec<String>,
    /// Newest mtime seen across the watched icon files.
    theme_stamp: Option<SystemTime>,
    last_check: Instant,
    /// The settings include the desktop's theme, which is asked for again now and then.
    follows_desktop: bool,
    last_desktop_check: Instant,
    /// The `iconThemes` setting as written, to resolve again when the desktop's theme changes.
    setting: Vec<String>,
    /// The theme's corners are square: Vanta Sharp rather than Round when nothing is set.
    square: bool,
    /// What the folders in Explorer's own icons are painted, as "#rrggbb".
    folder_color: String,
    /// The name the sidebar's icons are drawn by: with a Vanta theme first, its symbol without
    /// a folder (`-symbolic`) where it has one.
    sidebar_names: HashMap<String, String>,
    /// Home and the xdg-user-dirs folders, with the icon each has (`panes::special_folders`).
    special: HashMap<PathBuf, &'static str>,
    /// What the other folders are: git repositories, locked, games, projects.
    folder_kinds: crate::folder_kind::FolderKinds,
    /// For a list of names an icon goes by (joined), the one to draw it by (`preferred`).
    preferred_names: HashMap<(String, Option<u16>), Option<String>>,
}

impl IconCache {
    pub fn new(setting: Vec<String>, square: bool, folder_color: [u8; 3]) -> Self {
        let (themes, follows_desktop) = resolve(&setting, square);
        Self {
            textures: HashMap::new(),
            mime_db: xdg_mime::SharedMimeInfo::new(),
            overrides: HashMap::new(),
            theme_stamp: icon_theme_stamp(&themes),
            themes,
            last_check: Instant::now(),
            follows_desktop,
            last_desktop_check: Instant::now(),
            setting,
            square,
            folder_color: hex(folder_color),
            sidebar_names: HashMap::new(),
            special: crate::panes::special_folders().into_iter().collect(),
            folder_kinds: crate::folder_kind::FolderKinds::new(),
            preferred_names: HashMap::new(),
        }
    }

    /// Takes in what the folders turned out to be. Returns whether an icon changed.
    pub fn poll_folders(&mut self) -> bool {
        self.folder_kinds.poll()
    }

    /// A new folder color: what was drawn in the old one is stale.
    pub fn set_folder_color(&mut self, color: [u8; 3]) {
        let color = hex(color);
        if color != self.folder_color {
            self.folder_color = color;
            self.clear();
        }
    }

    /// The settings named other themes, or the theme's corners changed between round and
    /// square: look in those from now on, and forget what was drawn from the old ones.
    pub fn set_themes(&mut self, setting: Vec<String>, square: bool) {
        let (themes, follows_desktop) = resolve(&setting, square);
        self.setting = setting;
        self.square = square;
        self.follows_desktop = follows_desktop;
        self.last_desktop_check = Instant::now();
        if themes != self.themes {
            self.themes = themes;
            self.theme_stamp = icon_theme_stamp(&self.themes);
            self.clear();
        }
    }

    /// Drop all rasterized icons; next frame re-reads and re-renders the SVGs.
    pub fn clear(&mut self) {
        self.textures.clear();
        self.sidebar_names.clear();
        self.preferred_names.clear();
    }

    /// Detect that the icon theme itself was repainted, and drop the cache when it was.
    ///
    /// This must NOT be driven off the config reload. A desktop that recolours its icons on a
    /// theme switch does it in the background, after the colors themselves have changed.
    /// Invalidating on the config change re-reads the icons before they have been repainted and
    /// caches the outgoing theme's colors, so folder colors end up permanently one theme
    /// behind. Watching the icon files' mtimes removes the race, whenever the repaint finishes.
    ///
    /// Returns true when the cache was dropped, so the caller can force a redraw.
    pub fn poll_theme(&mut self) -> bool {
        if self.last_check.elapsed() < Duration::from_millis(400) {
            return false;
        }
        self.last_check = Instant::now();
        if self.follows_desktop && self.last_desktop_check.elapsed() >= DESKTOP_THEME_CHECK {
            self.last_desktop_check = Instant::now();
            let (themes, _) = resolve(&self.setting, self.square);
            if themes != self.themes {
                log::info!("icon themes are now {}; icon cache dropped", themes.join(", "));
                self.themes = themes;
                self.theme_stamp = icon_theme_stamp(&self.themes);
                self.clear();
                return true;
            }
        }
        let now = icon_theme_stamp(&self.themes);
        if now == self.theme_stamp {
            return false;
        }
        self.theme_stamp = now;
        // What a theme has may have changed with it (icons added or taken away), not only colors.
        self.clear();
        log::info!("icon theme repainted; icon cache dropped");
        true
    }

    /// The names an entry's icon goes by, the most specific first: an override, or for a folder
    /// `inode-directory` and `folder`, or for a file the names of its type (`type_names`).
    fn entry_names(&mut self, path: &Path, is_dir: bool) -> Vec<String> {
        if let Some(name) = self.overrides.get(path) {
            let mut names = vec![name.clone()];
            if let Some(major) = name.split('-').next() {
                names.push(format!("{major}-x-generic"));
            }
            names.push("text-x-generic".to_string());
            dedup(&mut names);
            return names;
        }
        if is_dir {
            return self.folder_names(path).into_iter().chain(["text-x-generic".to_string()]).collect();
        }
        let file = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        type_names(&self.mime_db, &file)
    }

    /// The names a folder's icon goes by, in the list and the sidebar alike: what it is first
    /// (Home, Downloads and the like, then `folder_kind`), then the freedesktop name for a
    /// folder, which icon themes (and Dolphin) use, and `folder`, which some themes have only.
    pub fn folder_names(&mut self, path: &Path) -> Vec<String> {
        let own = self.special.get(path).copied().or_else(|| self.folder_kinds.get(path));
        own.into_iter().chain(["inode-directory", "folder"]).map(String::from).collect()
    }

    /// `names` with the one to draw by in front: the most specific of them that the first theme
    /// in line having any of them draws (`preferred_name`). Asked once per set of names; `clear`
    /// forgets the answers.
    fn preferred(&mut self, names: Vec<String>, px: u32, bucket: Option<u16>) -> Vec<String> {
        let key = (names.join("\n"), bucket);
        let chosen = match self.preferred_names.get(&key) {
            Some(chosen) => chosen.clone(),
            None => {
                let chosen = preferred_name(&self.themes, &names, px, bucket);
                self.preferred_names.insert(key, chosen.clone());
                chosen
            }
        };
        first_by(names, chosen.as_deref())
    }

    /// The icon for the first of `names` there is one for, most specific first, as `get` draws
    /// it: a drive's names (`drive-harddisk-nvme`, then `-solidstate`, then `drive-harddisk`),
    /// taken from the first theme in line that has any of them (`preferred`).
    pub fn get_first(&mut self, ctx: &egui::Context, names: &[String], logical: f32, ppp: f32, tint: [u8; 3]) -> Option<egui::TextureId> {
        let px = (logical * ppp).round().max(1.0) as u32;
        let names = self.preferred(names.to_vec(), px, None);
        names.iter().find_map(|n| self.get(ctx, n, logical, ppp, tint))
    }

    /// Rasterize (or fetch cached) at `logical * ppp` physical pixels.
    /// Sidebar and other fixed-size chrome: resolve at the size actually being drawn, which
    /// is what icon themes are designed for.
    pub fn get(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        logical: f32,
        ppp: f32,
        tint: [u8; 3],
    ) -> Option<egui::TextureId> {
        let px = (logical * ppp).round().max(1.0) as u32;
        let name = self.sidebar_name(name, px);
        self.get_sized(ctx, &name, logical, ppp, tint, None)
    }

    /// `name`, or its symbol without a folder when the first theme is a Vanta theme that has
    /// one. Only the Vanta theme's own: the symbolic icons it inherits are another style.
    fn sidebar_name(&mut self, name: &str, px: u32) -> String {
        if let Some(n) = self.sidebar_names.get(name) {
            return n.clone();
        }
        let chosen = match self.themes.first() {
            Some(first) if is_vanta(first) && !name.ends_with("-symbolic") => {
                let symbolic = format!("{name}-symbolic");
                let own = lookup(std::slice::from_ref(first), &symbolic, px, None).is_some_and(|p| in_theme(&p, first));
                if own { symbolic } else { name.to_string() }
            }
            _ => name.to_string(),
        };
        self.sidebar_names.insert(name.to_string(), chosen.clone());
        chosen
    }

    fn get_sized(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        logical: f32,
        ppp: f32,
        tint: [u8; 3],
        bucket: Option<u16>,
    ) -> Option<egui::TextureId> {
        let px = (logical * ppp).round().max(1.0) as u32;
        let key = (name.to_string(), px, bucket);
        if let Some(cached) = self.textures.get(&key) {
            return cached.as_ref().map(|h| h.id());
        }

        let handle = rasterize(&self.themes, name, px, tint, &self.folder_color, bucket).map(|img| {
            ctx.load_texture(
                format!("icon:{name}:{px}"),
                img,
                egui::TextureOptions::LINEAR,
            )
        });
        let id = handle.as_ref().map(|h| h.id());
        self.textures.insert(key, handle);
        id
    }

    /// Resolve + rasterize, trying the names of `entry_names` in turn (the first theme's own
    /// first, `preferred`).
    pub fn get_for_entry(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        is_dir: bool,
        logical: f32,
        ppp: f32,
        tint: [u8; 3],
    ) -> Option<egui::TextureId> {
        let names = self.entry_names(path, is_dir);
        let bucket = Some(LOOKUP_SIZE);
        let names = self.preferred(names, LOOKUP_SIZE.into(), bucket);
        names.iter().find_map(|name| self.get_sized(ctx, name, logical, ppp, tint, bucket))
    }
}

/// Representative files from EVERY icon category we look up.
///
/// A repaint can be staged across categories and land over about a second (folders first, say,
/// and drives a second later). Watching only the first group left drive icons
/// one theme behind even after the folders were right. Because the stamp is the newest time across
/// every category, a staged repaint simply invalidates twice, and each pass re-reads what is
/// current.
fn icon_theme_stamp(themes: &[String]) -> Option<SystemTime> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let candidates = [
        "mimetypes/22/inode-directory.svg",
        "mimetypes/64/inode-directory.svg",
        "places/22/folder.svg",
        "places/64/folder.svg",
        "devices/22/drive-harddisk.svg",
        "devices/64/drive-harddisk.svg",
        "devices/22/drive-removable-media-usb.svg",
        "actions/22/document-open.svg",
        // rewritten once a sweep over the categories finishes
        "index.theme",
    ];
    // Only the first theme is watched: it is the one a desktop repaints, and the ones behind it
    // are fallbacks that do not change.
    let base = home.join(".local/share/icons").join(themes.first()?);
    candidates
        .iter()
        .filter_map(|rel| std::fs::metadata(base.join(rel)).ok()?.modified().ok())
        .max()
}

fn rasterize(themes: &[String], name: &str, px: u32, tint: [u8; 3], folder: &str, bucket: Option<u16>) -> Option<egui::ColorImage> {
    let path = lookup(themes, name, px, bucket)?;
    if is_png(&path) {
        return bitmap(themes, name, &path, px);
    }
    let svg = std::fs::read_to_string(&path).ok()?;
    let svg = if from_own_theme(&path) {
        paint_own(&svg, &path, folder, &on_folder(tint, folder))
    } else if from_vanta_theme(&path) {
        paint_vanta(&svg, folder, &hex(tint))
    } else {
        svg
    };
    // usvg does not resolve CSS currentColor, and breeze icons rely on it, so the theme's text
    // color is substituted in before the SVG is parsed.
    let svg = svg.replace("currentColor", &hex(tint));

    let opts = resvg::usvg::Options {
        resources_dir: path.parent().map(|p| p.to_path_buf()),
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_str(&svg, &opts).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(px, px)?;
    let size = tree.size();
    let scale = (px as f32 / size.width()).min(px as f32 / size.height());
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(egui::ColorImage::from_rgba_premultiplied(
        [px as usize, px as usize],
        pixmap.data(),
    ))
}

/// Icon themes ship genuinely DIFFERENT artwork per size bucket, Breeze's 22px folder is
/// not just a scaled 64px folder. Resolving at the requested pixel size therefore made the
/// grid change folder art as it zoomed: at 46px the lookup landed in a different bucket than
/// at every other zoom step, so folders visibly changed shape mid-zoom.
///
/// Resolve at one canonical size instead, so every zoom level shows the same icon. `px` is
/// still what we rasterize the SVG at (and is part of the cache key), so this costs no
/// sharpness, it only fixes WHICH file is chosen.
///
/// The bucket is 96 deliberately: a breeze icon theme ships 16/22/24/32/48/64/96 and NO
/// scalable, and each bucket is separate artwork (different checksums). 64 is the odd one out
/// visually, and it is what 46 logical pixels resolved to. 96 is the largest and matches the
/// larger zoom steps.
const LOOKUP_SIZE: u16 = 96;

/// `bucket` pins the size looked up for the FILE VIEW, where an icon must not change shape as
/// the grid zooms. Chrome drawn at a fixed size (the sidebar) passes None and gets the
/// size-appropriate artwork the theme intends, pinning it too made sidebar folders change.
fn lookup(themes: &[String], name: &str, px: u32, bucket: Option<u16>) -> Option<PathBuf> {
    let want = bucket.unwrap_or(px.min(u16::MAX as u32) as u16);
    for theme in themes {
        // An SVG when the theme has one: it is drawn sharp at any size. PNGs are for themes
        // drawn only in them.
        let found = freedesktop_icons::lookup(name)
            .with_theme(theme)
            .with_size(want)
            .force_svg()
            .find()
            .filter(|p| p.extension().is_some_and(|e| e == "svg"))
            .or_else(|| freedesktop_icons::lookup(name).with_theme(theme).with_size(want).find());
        // A size pinned for the file view is a size of artwork, not of a screen's scale: a
        // folder for 24 px at 3x (`24@3x`) counted as 72, nearer 96 than the 64 one, and the
        // small outline came out where the full folder was asked for.
        let found = match (found, bucket) {
            (Some(p), Some(_)) => Some(unscaled(&p, want).unwrap_or(p)),
            (found, _) => found,
        };
        if let Some(p) = found {
            if p.extension().is_some_and(|e| e == "svg") || is_png(&p) {
                return Some(p);
            }
        }
    }
    None
}

/// For an icon found in a folder meant for a screen's scale (`places/24@3x`, `24x24@2/apps`),
/// the same icon in the plain size folder beside it nearest `want`, the larger first.
fn unscaled(path: &Path, want: u16) -> Option<PathBuf> {
    let file = path.file_name()?;
    let size_dir = path.parent()?;
    let up = size_dir.parent()?;
    // The size is in the folder over the file (`places/24@3x`) or the one over that
    // (`24x24@2/places`).
    let (sizes, context): (&Path, Option<&std::ffi::OsStr>) = if size_dir.file_name()?.to_string_lossy().contains('@') {
        (up, None)
    } else if up.file_name()?.to_string_lossy().contains('@') {
        (up.parent()?, Some(size_dir.file_name()?))
    } else {
        return None;
    };
    let size_of = |n: &str| n.split(['x', '@']).next()?.parse::<u16>().ok();
    let mut best: Option<(u16, PathBuf)> = None;
    for e in std::fs::read_dir(sizes).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.contains('@') {
            continue;
        }
        let Some(size) = size_of(&name) else { continue };
        let candidate = match context {
            Some(c) => e.path().join(c).join(file),
            None => e.path().join(file),
        };
        if !candidate.exists() {
            continue;
        }
        // At least the size wanted, as small as can be; else the largest there is.
        let better = match &best {
            None => true,
            Some((b, _)) => match (size >= want, *b >= want) {
                (true, true) => size < *b,
                (true, false) => true,
                (false, true) => false,
                (false, false) => size > *b,
            },
        };
        if better {
            best = Some((size, candidate));
        }
    }
    best.map(|(_, p)| p)
}

/// The names a file's icon goes by, from its type, the most specific first: the type's own
/// icon (`image-jpeg`), the generic icon shared-mime-info gives the type (`x-office-document`
/// for a .docx, `package-x-generic` for a .zip, `text-x-script` for a .sh), and the generic icon
/// of its major type (`image-x-generic`). `text-x-generic` is last for anything.
fn type_names(db: &xdg_mime::SharedMimeInfo, file: &str) -> Vec<String> {
    let mut names = Vec::new();
    // By name alone these are a Keynote presentation and a Publisher document; here they are
    // nearly always a private and a public key.
    if matches!(Path::new(file).extension().and_then(|e| e.to_str()), Some("key" | "pub")) {
        names.push("application-x-pem-key".to_string());
    }
    // Where several types match (`*.json` is both `application/json` and
    // `application/schema+json`, in no set order), the one the others are kinds of, else the
    // first by name, so a file has the same icon every time.
    let mut guesses = db.get_mime_types_from_file_name(file);
    guesses.sort_by(|a, b| a.essence_str().cmp(b.essence_str()));
    let base = guesses.iter().position(|a| guesses.iter().all(|b| db.mime_type_subclass(b, a))).unwrap_or(0);
    if let Some(mime) = guesses.get(base) {
        names.push(mime.essence_str().replace('/', "-"));
        names.extend(db.lookup_generic_icon_name(mime));
        names.push(format!("{}-x-generic", mime.type_()));
    }
    names.push("text-x-generic".to_string());
    dedup(&mut names);
    names
}

fn dedup(names: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    names.retain(|n| seen.insert(n.clone()));
}

/// Of `names`, most specific first, the one the first theme in line that has any of them draws,
/// the most specific it has. A theme's lookup follows its `Inherits=` for each name in turn, so
/// without this Breeze's `image-jpeg` wins over Vanta Round's own `image-x-generic`, and with
/// Vanta Breeze first Vanta Round's `drive-harddisk-nvme` wins over Breeze's `drive-harddisk`:
/// a folder or the sidebar shows two styles side by side. What a theme inherits counts as its
/// own (Papirus-Dark draws little itself and inherits Papirus), except from a theme further
/// down the line, which has its turn after. None: no theme has any of them.
fn preferred_name(themes: &[String], names: &[String], px: u32, bucket: Option<u16>) -> Option<String> {
    for (i, theme) in themes.iter().enumerate() {
        let later = &themes[i + 1..];
        for name in names {
            if let Some(p) = lookup(std::slice::from_ref(theme), name, px, bucket) {
                if !later.iter().any(|t| in_theme(&p, t)) {
                    return Some(name.clone());
                }
            }
        }
    }
    None
}

/// `names` with `chosen` moved to the front.
fn first_by(mut names: Vec<String>, chosen: Option<&str>) -> Vec<String> {
    if let Some(chosen) = chosen {
        if let Some(i) = names.iter().position(|n| n == chosen) {
            let n = names.remove(i);
            names.insert(0, n);
        }
    }
    names
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Whether an icon file is one of Explorer's own, wherever the theme is installed.
fn from_own_theme(path: &Path) -> bool {
    in_theme(path, OWN_THEME)
}

/// Whether `path` is in the icon theme folder `theme` (`.../icons/<theme>/...`).
fn in_theme(path: &Path, theme: &str) -> bool {
    path.components().collect::<Vec<_>>().windows(2).any(|w| w[0].as_os_str() == "icons" && w[1].as_os_str() == theme)
}

fn from_vanta_theme(path: &Path) -> bool {
    path.components().collect::<Vec<_>>().windows(2).any(|w| w[0].as_os_str() == "icons" && is_vanta(&w[1].as_os_str().to_string_lossy()))
}

/// A Vanta icon: what is marked `ColorScheme-Accent` (a folder and its symbol, a drive) in the
/// folder color, and anything marked `ColorScheme-Text` in the text color (none of the folders
/// is, since the symbols went over to the folder color).
fn paint_vanta(svg: &str, folder: &str, text: &str) -> String {
    paint_tags(svg, |tag| {
        if tag.contains("ColorScheme-Accent") {
            Some(folder)
        } else if tag.contains("ColorScheme-Text") {
            Some(text)
        } else {
            None
        }
    })
}

/// The white Breeze Dark draws the symbol on a colored folder in (Documents, Music, ...).
const ON_FOLDER: &str = "#fcfcfc";

/// What the symbol on a colored folder is drawn in. Breeze Dark draws it white and Breeze Light
/// in its dark text color, so a dark palette keeps the white, and a light one takes its text
/// color unless the folder is too dark for that to read on it.
fn on_folder(tint: [u8; 3], folder: &str) -> String {
    use vanta_ui::theme::{color32, contrast, is_light};
    let text = egui::Color32::from_rgb(tint[0], tint[1], tint[2]);
    let white = egui::Color32::from_rgb(0xfc, 0xfc, 0xfc);
    match vanta_config::palette::parse_color(folder).map(color32) {
        Some(body) if is_light(text) && contrast(text, body) >= contrast(white, body) => hex(tint),
        _ => ON_FOLDER.into(),
    }
}

/// Explorer's own icons in the folder color. Breeze marks the colored part of an icon (the body
/// of a folder) with the class `ColorScheme-Accent` and fills it with `currentColor`, which KDE
/// replaces with the desktop's accent. The same is done here with `folder`, element by element,
/// and the symbol on such a folder is drawn in `symbol` (see `on_folder`). The small one-color
/// folders (the sidebar's) have no colored part: they are drawn in the folder color as a whole.
/// Anything else keeps `currentColor`, which becomes the text color, as in any other theme.
fn paint_own(svg: &str, path: &Path, folder: &str, symbol: &str) -> String {
    if svg.contains("ColorScheme-Accent") {
        return paint_tags(svg, |tag| {
            if tag.contains("ColorScheme-Accent") {
                Some(folder)
            } else if tag.contains("ColorScheme-Text") {
                Some(symbol)
            } else {
                None
            }
        });
    }
    // The file the name links to: file types such as inode-directory are links into places.
    let place = std::fs::canonicalize(path).is_ok_and(|p| p.parent().and_then(Path::parent).is_some_and(|c| c.ends_with("places")));
    if place { svg.replace("currentColor", folder) } else { svg.to_string() }
}

/// `currentColor` replaced, element by element, with what `pick` gives for the element's tag.
fn paint_tags<'a>(svg: &str, pick: impl Fn(&str) -> Option<&'a str>) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let end = rest[start..].find('>').map_or(rest.len(), |e| start + e + 1);
        let tag = &rest[start..end];
        match pick(tag) {
            Some(color) => out.push_str(&tag.replace("currentColor", color)),
            None => out.push_str(tag),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn is_png(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

/// A theme drawn in PNG rather than SVG (Yaru, the one Omarchy uses): the pixels as they are,
/// scaled to `px`. A bitmap cannot take the theme's text color the way an SVG does; a theme
/// like that comes in the colors it was made in, and a desktop that wants other colors picks
/// another variant of it, which `poll_theme` notices.
///
/// Such themes ship a few fixed sizes (Yaru: 16, 24, 32, 48 and 256), and the lookup may land
/// on one smaller than wanted. Scaling a 48 up to a 128-pixel grid tile is what makes icons
/// soft, so a larger one is looked for first and scaled down instead.
fn bitmap(themes: &[String], name: &str, path: &Path, px: u32) -> Option<egui::ColorImage> {
    let mut img = image::open(path).ok()?.to_rgba8();
    if img.width().max(img.height()) < px {
        let larger = lookup(themes, name, 256, None)
            .filter(|p| is_png(p))
            .and_then(|p| image::open(p).ok())
            .map(|i| i.to_rgba8())
            .filter(|i| i.width().max(i.height()) > img.width().max(img.height()));
        if let Some(l) = larger {
            img = l;
        }
    }
    Some(fit(img, px))
}

/// Scaled so the longer side is `px`, kept in proportion and centered on a square of `px`.
fn fit(img: image::RgbaImage, px: u32) -> egui::ColorImage {
    let (w, h) = img.dimensions();
    let s = px as f32 / w.max(h).max(1) as f32;
    let (nw, nh) = (((w as f32 * s).round() as u32).clamp(1, px), ((h as f32 * s).round() as u32).clamp(1, px));
    let img = if (nw, nh) == (w, h) { img } else { image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Lanczos3) };
    let mut square = image::RgbaImage::new(px, px);
    image::imageops::overlay(&mut square, &img, ((px - nw) / 2) as i64, ((px - nh) / 2) as i64);
    egui::ColorImage::from_rgba_unmultiplied([px as usize, px as usize], square.as_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(path: &Path, size: u32, rgba: [u8; 4]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::RgbaImage::from_pixel(size, size, image::Rgba(rgba)).save(path).unwrap();
    }

    /// A theme drawn only in PNG, at a small and a large fixed size, the way Yaru is. The icon
    /// is found at all (it used to be skipped for not being an SVG), comes out at the size asked
    /// for, and a large tile is cut from the large artwork rather than blown up from the small.
    #[test]
    fn a_png_theme_gives_icons_and_the_larger_artwork_for_a_large_tile() {
        let data = std::env::temp_dir().join(format!("vantaexplorer-pngtheme-{}", std::process::id()));
        let theme = data.join("icons/PngOnly");
        std::fs::create_dir_all(&theme).unwrap();
        std::fs::write(
            theme.join("index.theme"),
            "[Icon Theme]\nName=PngOnly\nDirectories=22x22/places,48x48/places,256x256/places\n\n\
             [22x22/places]\nSize=22\nType=Fixed\n\n\
             [48x48/places]\nSize=48\nType=Fixed\n\n[256x256/places]\nSize=256\nType=Fixed\n",
        )
        .unwrap();
        png(&theme.join("22x22/places/folder.png"), 22, [0, 255, 0, 255]);
        png(&theme.join("48x48/places/folder.png"), 48, [255, 0, 0, 255]);
        png(&theme.join("256x256/places/folder.png"), 256, [0, 0, 255, 255]);
        // Read once, by the first lookup in this process; nothing else in these tests looks icons up.
        std::env::set_var("XDG_DATA_HOME", &data);

        let themes = vec!["PngOnly".to_string()];
        let small = rasterize(&themes, "folder", 24, [255, 255, 255], "#ffffff", None).expect("a PNG icon is used");
        assert_eq!(small.size, [24, 24]);
        let large = rasterize(&themes, "folder", 128, [255, 255, 255], "#ffffff", None).expect("a PNG icon is used");
        assert_eq!(large.size, [128, 128]);
        let mid = large.pixels[64 * 128 + 64];
        assert_eq!((mid.r(), mid.b()), (0, 255), "the 256 artwork scaled down, not the 48 scaled up");
        // The file view: the folder looked up at one size, whatever size it is shown at.
        let file = |bucket| lookup(&themes, "folder", 128, Some(bucket)).unwrap();
        assert!(file(LOOKUP_SIZE).ends_with("48x48/places/folder.png"));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_bitmap_that_is_not_square_is_centred_on_a_square() {
        let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([0, 255, 0, 255]));
        let out = fit(img, 32);
        assert_eq!(out.size, [32, 32]);
        assert_eq!(out.pixels[0].a(), 0, "above the picture stays clear");
        assert_eq!(out.pixels[16 * 32 + 16].g(), 255, "the picture sits in the middle");
    }

    /// No setting: Explorer's own icons first (Vanta Round's folders, then the file types), the desktop's behind them, and the desktop's is
    /// followed. A list of names is used as written; "desktop" in it stands for the desktop's.
    #[test]
    fn the_setting_resolves_to_own_icons_then_the_desktops() {
        let (themes, follows) = resolve(&[], false);
        assert_eq!(themes[..2], [DEFAULT_THEME, OWN_THEME]);
        assert!(themes.len() > 1 && themes.last().unwrap() == "hicolor");
        assert!(follows);

        let mine = vec!["breeze-dark-walther".to_string(), "hicolor".to_string()];
        assert_eq!(resolve(&mine, false), (mine.clone(), false));

        let (themes, follows) = resolve(&["desktop".to_string()], false);
        assert!(!themes.contains(&OWN_THEME.to_string()));
        assert!(follows);
    }

    /// Downloads in the list is drawn as in the sidebar, with Vanta's download folder, and a
    /// folder of the same name elsewhere is a plain folder.
    #[test]
    fn a_special_folder_in_the_list_has_its_own_icon() {
        let mut cache = IconCache::new(Vec::new(), false, [0, 0, 0]);
        cache.special = [(PathBuf::from("/home/u/Downloads"), "folder-download")].into_iter().collect();
        assert_eq!(cache.entry_names(Path::new("/home/u/Downloads"), true)[..2], ["folder-download", "inode-directory"]);
        assert_eq!(cache.entry_names(Path::new("/tmp/Downloads"), true)[0], "inode-directory");
        let names = cache.entry_names(Path::new("/home/u/Downloads"), true);
        let names = cache.preferred(names, LOOKUP_SIZE.into(), Some(LOOKUP_SIZE));
        if lookup(&["vanta-round".to_string()], "folder-download", LOOKUP_SIZE.into(), Some(LOOKUP_SIZE)).is_some() {
            assert_eq!(names[0], "folder-download", "Vanta Round draws it, so it is drawn by it");
        }
    }

    /// A theme with square corners gets Vanta Sharp when nothing is set, but a theme named in the
    /// setting is used whatever the corners.
    #[test]
    fn square_corners_give_vanta_sharp_unless_one_is_named() {
        assert_eq!(resolve(&[], true).0[..2], [SQUARE_THEME, OWN_THEME]);
        assert_eq!(resolve(&["vanta-round".into()], true).0, ["vanta-round", OWN_THEME]);
        assert!(crate::config::Config::from_value(&serde_json::json!({ "shape": { "cornerRadius": 0 } })).square);
        assert!(!crate::config::Config::from_value(&serde_json::json!({ "shape": { "cornerRadius": 6 } })).square);
        assert!(!crate::config::Config::default().square, "Round when the theme says nothing");
    }

    /// The small one-color folder in Explorer's own icons (the sidebar's, when the Breeze ones
    /// are chosen) is drawn in the folder color as a whole, not in the text color.
    #[test]
    fn the_own_small_folder_takes_the_folder_color() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("assets/icon-theme/{OWN_THEME}/places/22/folder.svg"));
        let svg = std::fs::read_to_string(&path).unwrap();
        assert!(svg.contains("currentColor"));
        let out = paint_own(&svg, &path, "#e68e0d", ON_FOLDER);
        assert!(out.contains("#e68e0d") && !out.contains("currentColor"), "{out}");
    }

    /// The Vanta folders come with Explorer and are its default: every one of them reads, and
    /// takes the folder color as a whole, the symbol on a folder too, with no other color left
    /// in it. The sidebar's set has the same names with `-symbolic`.
    #[test]
    fn the_vanta_folders_are_whole_and_take_the_theme_colors() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon-theme");
        let names = [
            "folder", "folder-open", "user-home", "folder-documents", "folder-download", "folder-pictures", "folder-music", "folder-videos",
            "user-desktop", "folder-templates", "folder-publicshare", "folder-cloud", "folder-network", "folder-recent", "user-trash", "user-trash-full",
            "folder-git", "folder-games", "folder-development", "folder-locked",
        ];
        for (theme, dirs) in [("vanta-round", &["scalable"][..]), ("vanta-sharp", &["scalable"])] {
            let index = std::fs::read_to_string(root.join(theme).join("index.theme")).unwrap();
            assert!(index.contains(&format!("Inherits={OWN_THEME}")), "{theme}: what it does not draw comes from Explorer's own icons");
            for dir in dirs {
                let places = root.join(theme).join("places").join(dir);
                for name in names.iter().flat_map(|n| [n.to_string(), format!("{n}-symbolic")]).chain(["inode-directory".to_string()]) {
                    let path = places.join(format!("{name}.svg"));
                    let svg = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                    let painted = paint_vanta(&svg, "#e68e0d", "#123456");
                    assert!(!painted.contains("currentColor"), "{}: a part with no class", path.display());
                    assert!(!svg.contains("<style") && !svg.contains("Gradient") && !svg.contains("<text"), "{}", path.display());
                    let colors: std::collections::BTreeSet<&str> = painted.match_indices('#').map(|(i, _)| &painted[i..i + 7]).collect();
                    assert!(colors.iter().all(|c| *c == "#e68e0d"), "{}: one color, the folder's: {colors:?}", path.display());
                    assert!(resvg::usvg::Tree::from_str(&painted, &Default::default()).is_ok(), "{}", path.display());
                }
            }
        }
        assert_eq!(resolve(&[], false).0[..2], [DEFAULT_THEME.to_string(), OWN_THEME.to_string()]);
        assert_eq!(resolve(&["vanta-sharp".into(), "hicolor".into()], false).0, ["vanta-sharp", OWN_THEME, "hicolor"]);
        // Vanta Breeze is Breeze, not a Vanta theme, and a setting with its old name still finds it.
        assert!(!is_vanta(OWN_THEME));
        assert_eq!(resolve(&["vantaexplorer".into(), "vanta-round".into()], false).0, [OWN_THEME, "vanta-round"]);
    }

    /// The Vanta drives are drawn in one color, the folder color, as the sidebar's symbols
    /// are. A file type is in one color of its own, written in, so the theme's colors leave it
    /// as it is. Every icon reads, and none leaves `currentColor` for a part without a class.
    #[test]
    fn the_vanta_drives_and_file_types_are_whole() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon-theme");
        let drives = [
            "drive-harddisk", "drive-harddisk-solidstate", "drive-harddisk-nvme", "drive-optical", "drive-removable-media", "drive-removable-media-usb",
            "drive-harddisk-encrypted", "media-flash-sd-mmc", "drive-image",
        ];
        for theme in ["vanta-round", "vanta-sharp"] {
            let index = std::fs::read_to_string(root.join(theme).join("index.theme")).unwrap();
            for dir in ["places/scalable", "mimetypes/scalable", "devices/scalable"] {
                assert!(index.contains(&format!("[{dir}]")), "{theme}: {dir} is listed in index.theme");
            }
            for name in drives {
                let path = root.join(theme).join(format!("devices/scalable/{name}.svg"));
                let svg = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                let painted = paint_vanta(&svg, "#e68e0d", "#123456");
                assert!(painted.contains("#e68e0d") && !painted.contains("#123456") && !painted.contains("currentColor"), "{}", path.display());
                assert!(resvg::usvg::Tree::from_str(&painted, &Default::default()).is_ok(), "{}", path.display());
            }
            let types = std::fs::read_dir(root.join(theme).join("mimetypes/scalable")).unwrap();
            let mut count = 0;
            for e in types.flatten() {
                let path = e.path();
                let svg = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                let painted = paint_vanta(&svg, "#e68e0d", "#123456");
                assert!(!svg.contains("currentColor") && !svg.contains("ColorScheme"), "{}: a theme color in a file type", path.display());
                let colors: std::collections::BTreeSet<&str> = svg.match_indices('#').map(|(i, _)| &svg[i..i + 7]).collect();
                assert_eq!(colors.len(), 1, "{}: one color, not {colors:?}", path.display());
                assert!(!svg.contains("<style") && !svg.contains("Gradient") && !svg.contains("<text"), "{}", path.display());
                assert!(resvg::usvg::Tree::from_str(&painted, &Default::default()).is_ok(), "{}", path.display());
                count += 1;
            }
            assert!(count >= 50, "{theme}: {count} file types");
        }
    }

    /// The name the first theme in line draws goes first, so under Vanta Round a .jpg shows its
    /// `image-x-generic` and not the `image-jpeg` it inherits from Breeze. None leaves the
    /// freedesktop order as it is.
    #[test]
    fn the_first_themes_own_icon_goes_first() {
        let names = ["image-jpeg", "image-x-generic", "text-x-generic"].map(String::from).to_vec();
        assert_eq!(first_by(names.clone(), Some("image-x-generic")), ["image-x-generic", "image-jpeg", "text-x-generic"]);
        assert_eq!(first_by(names.clone(), Some("image-jpeg")), names);
        assert_eq!(first_by(names.clone(), None), names);
    }

    /// Common files get the Vanta icon meant for them, through the type's own name, its generic
    /// icon in shared-mime-info, or the generic icon of its major type, and links such as
    /// `text-rust` for `text-x-rust` keep up with the names shared-mime-info uses today.
    #[test]
    fn common_files_get_their_vanta_icon() {
        let db = xdg_mime::SharedMimeInfo::new();
        if db.get_mime_types_from_file_name("a.jpg").is_empty() {
            eprintln!("no shared-mime-info here; nothing to check");
            return;
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon-theme");
        let files = [
            ("a.txt", "text-x-generic"), ("a.md", "text-markdown"), ("a.pdf", "application-pdf"), ("a.jpg", "image-x-generic"),
            ("a.png", "image-x-generic"), ("a.svg", "image-svg+xml"), ("a.mp4", "video-x-generic"), ("a.mkv", "video-x-generic"),
            ("a.mp3", "audio-x-generic"), ("a.flac", "audio-x-generic"), ("a.zip", "package-x-generic"), ("a.7z", "package-x-generic"),
            ("a.tar.gz", "package-x-generic"), ("a.docx", "x-office-document"), ("a.odt", "x-office-document"),
            ("a.xlsx", "x-office-spreadsheet"), ("a.pptx", "x-office-presentation"), ("a.ttf", "font-x-generic"),
            ("a.iso", "application-x-cd-image"), ("a.sh", "application-x-shellscript"), ("a.py", "text-x-python"),
            ("a.rs", "text-x-rust"), ("a.c", "text-x-csrc"), ("a.json", "application-json"), ("a.html", "text-html"),
            ("a.css", "text-css"), ("a.desktop", "application-x-desktop"), ("a.exe", "application-x-executable"),
            ("a.epub", "application-epub+zip"), ("a.torrent", "application-x-bittorrent"), ("a.log", "text-x-log"),
            ("a.vxq", "unknown"), ("a.cpp", "text-x-c++src"), ("a.h", "text-x-chdr"), ("a.hpp", "text-x-chdr"), ("a.go", "text-x-go"),
            ("a.cs", "text-x-csharp"), ("a.lua", "text-x-lua"), ("a.kt", "text-x-kotlin"), ("a.toml", "application-toml"),
            ("a.patch", "text-x-patch"), ("a.diff", "text-x-patch"), ("Dockerfile", "text-x-dockerfile"), ("a.js", "text-javascript"),
            ("a.php", "application-x-php"), ("a.java", "text-x-java"), ("a.jar", "text-x-java"), ("a.srt", "application-x-subrip"),
            ("a.ass", "application-x-subrip"), ("a.vtt", "application-x-subrip"), ("a.crt", "application-pkix-cert"),
            ("a.cer", "application-pkix-cert"), ("a.key", "application-x-pem-key"), ("id_ed25519.pub", "application-x-pem-key"), ("a.p12", "application-x-pem-key"),
            ("a.gpg", "application-pgp-encrypted"), ("a.eml", "message-rfc822"), ("a.lnk", "application-x-ms-shortcut"),
            ("a.vdi", "application-x-vdi-disk"), ("a.vmdk", "application-x-vdi-disk"), ("a.qcow2", "application-x-vdi-disk"),
            ("a.deb", "application-vnd.debian.binary-package"), ("a.rpm", "application-vnd.debian.binary-package"),
            ("a.flatpak", "application-vnd.debian.binary-package"), ("a.apk", "application-vnd.debian.binary-package"),
        ];
        for theme in ["vanta-round", "vanta-sharp"] {
            let dir = root.join(theme).join("mimetypes/scalable");
            for (file, want) in files {
                let names = type_names(&db, file);
                let own = names.iter().map(|n| dir.join(format!("{n}.svg"))).find(|p| p.exists());
                let drawn = own.and_then(|p| std::fs::canonicalize(p).ok()).and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()));
                assert_eq!(drawn.as_deref(), Some(want), "{theme}: {file} ({names:?})");
            }
        }
    }

    /// A Breeze folder: the body takes the folder color, the symbol on it stays white, and a
    /// part without a class is left alone.
    #[test]
    fn a_folder_body_is_painted_and_its_symbol_stays_white() {
        let svg = r#"<svg><path style="fill:currentColor" class="ColorScheme-Accent"/><path style="fill-opacity:0.33"/><path class="ColorScheme-Text" style="fill:currentColor"/></svg>"#;
        let out = paint_own(svg, Path::new("/nowhere/folder.svg"), "#e68e0d", ON_FOLDER);
        assert_eq!(
            out,
            r##"<svg><path style="fill:#e68e0d" class="ColorScheme-Accent"/><path style="fill-opacity:0.33"/><path class="ColorScheme-Text" style="fill:#fcfcfc"/></svg>"##
        );
    }

    /// A small one-color folder (the sidebar's) is drawn in the folder color as a whole, also
    /// when it is reached through a file type that links to it; a file type of its own is not.
    #[test]
    fn small_folders_take_the_folder_color_and_file_types_do_not() {
        let dir = std::env::temp_dir().join(format!("vx-own-{}", std::process::id()));
        let theme = dir.join("icons").join(OWN_THEME);
        let svg = r#"<svg><path class="ColorScheme-Text" style="fill:currentColor"/></svg>"#;
        for rel in ["places/22/folder.svg", "mimetypes/22/text-plain.svg"] {
            std::fs::create_dir_all(theme.join(rel).parent().unwrap()).unwrap();
            std::fs::write(theme.join(rel), svg).unwrap();
        }
        let link = theme.join("mimetypes/22/inode-directory.svg");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("../../places/22/folder.svg", &link).unwrap();

        assert!(from_own_theme(&link));
        assert!(!from_own_theme(Path::new("/usr/share/icons/breeze-dark/places/22/folder.svg")));
        assert!(paint_own(svg, &theme.join("places/22/folder.svg"), "#7aa2f7", ON_FOLDER).contains("#7aa2f7"));
        assert!(paint_own(svg, &link, "#7aa2f7", ON_FOLDER).contains("#7aa2f7"));
        assert_eq!(paint_own(svg, &theme.join("mimetypes/22/text-plain.svg"), "#7aa2f7", ON_FOLDER), svg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The symbol on a colored folder: white on any dark palette, Breeze Dark's included, and
    /// the text color on a light one, as Breeze Light draws it, unless the folder is too dark.
    #[test]
    fn the_symbol_on_a_folder_follows_the_palette() {
        assert_eq!(on_folder([0xfc, 0xfc, 0xfc], "#3daee9"), ON_FOLDER);
        assert_eq!(on_folder([0xbd, 0x97, 0xf7], "#bd97f7"), ON_FOLDER);
        assert_eq!(on_folder([0x23, 0x26, 0x29], "#3daee9"), "#232629");
        assert_eq!(on_folder([0x23, 0x26, 0x29], "#1d2a3a"), ON_FOLDER);
    }
}


#[cfg(test)]
mod unscaled_tests {
    /// A folder for a screen's scale is not a size: the plain size nearest the one wanted is
    /// taken instead, in both ways themes lay their folders out.
    #[test]
    fn a_scaled_folder_gives_way_to_the_plain_size() {
        let d = std::env::temp_dir().join(format!("vx-unscaled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for dir in ["mimetypes/24", "mimetypes/24@3x", "mimetypes/32", "mimetypes/64", "16x16/places", "48x48@2/places", "48x48/places"] {
            std::fs::create_dir_all(d.join(dir)).unwrap();
            std::fs::write(d.join(dir).join("inode-directory.svg"), "<svg/>").unwrap();
        }
        let got = super::unscaled(&d.join("mimetypes/24@3x/inode-directory.svg"), 96).unwrap();
        assert!(got.ends_with("mimetypes/64/inode-directory.svg"), "{got:?}: the largest when none is as big");
        let got = super::unscaled(&d.join("mimetypes/24@3x/inode-directory.svg"), 30).unwrap();
        assert!(got.ends_with("mimetypes/32/inode-directory.svg"), "{got:?}: the smallest at least as big");
        let got = super::unscaled(&d.join("48x48@2/places/inode-directory.svg"), 40).unwrap();
        assert!(got.ends_with("48x48/places/inode-directory.svg"), "{got:?}");
        assert_eq!(super::unscaled(&d.join("mimetypes/64/inode-directory.svg"), 96), None, "a plain size is kept");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
