//! Properties (Alt+Enter): what a file or folder is, how big, whose, who may do what with it,
//! when it changed, and what opens it. The folder sizes are counted in the background while the
//! window is open. Who may read, write and run one item can be changed there by its owner,
//! through the file operations, so Ctrl+Z gives the old permissions back.

use std::path::{Path, PathBuf};

use crate::dir_size::DirSize;
use crate::stops::Stops;

/// One open Properties window.
pub struct Properties {
    paths: Vec<PathBuf>,
    /// Facts read once when the window opened (the folder sizes are counted as it stays).
    rows: Vec<(String, String)>,
    /// The folders among `paths`, measured together.
    folders: DirSize,
    /// The files' own bytes and count, read when the window opened.
    file_bytes: u64,
    file_count: u64,
    has_folders: bool,
    /// For a single file: its type, for "Change..." (the Open with window, set as default).
    mime: Option<String>,
    /// The one item whose permissions may be changed here (yours, and not a link), and
    /// whether it is a folder.
    editable: Option<(PathBuf, bool)>,
    /// Its permission bits as last read from disk, read again every frame so an undo while the
    /// window is open shows.
    seen: u32,
    /// As the boxes show them: a change made here is shown at once, before the file operation
    /// has run.
    shown: u32,
    /// For a single regular file: its SHA-256, asked for with a button and worked out by
    /// coreutils' `sha256sum` on a thread of its own, so a big file does not hold the window up.
    checksum: Checksum,
    /// The text on the clipboard, read once the checksum is worked out (None: not read yet),
    /// to compare with a SHA-256 copied from where the file came from.
    clip: Option<Option<String>>,
    /// The one item's comment, when there is one or it may be given one.
    comment: Option<Note>,
    /// Whether tags may be put on them.
    taggable: bool,
    /// For a single video: its sound, subtitles and chapters.
    tracks: crate::tracks::Tracks,
    /// Where the keyboard can be among its buttons, boxes and the comment.
    stops: Stops,
    /// The comment had the focus when it was last drawn. Asked for then, since egui takes the
    /// focus away on Escape before anybody hears of the key.
    writing: bool,
}

/// The comment being written.
struct Note {
    path: PathBuf,
    /// On disk as last read: read again every frame, so an undo while the window is open shows.
    seen: String,
    /// In the field.
    text: String,
    /// The last one asked to be written, so it is not asked for twice before it is.
    sent: Option<String>,
    writable: bool,
}

impl Note {
    fn new(path: &Path) -> Option<Self> {
        let seen = crate::xdg::get(path, crate::xdg::Attr::Comment).unwrap_or_default();
        let writable = crate::xdg::writable(path);
        (writable || !seen.is_empty()).then(|| Note { path: path.into(), text: seen.clone(), seen, sent: None, writable })
    }

    fn reread(&mut self) {
        let now = crate::xdg::get(&self.path, crate::xdg::Attr::Comment).unwrap_or_default();
        if now != self.seen {
            self.seen = now.clone();
            self.text = now;
            self.sent = None;
        }
    }

    /// What is written and not saved yet, taken to be saved.
    fn take(&mut self) -> Option<crate::xdg::Change> {
        if self.text == *self.sent.as_ref().unwrap_or(&self.seen) {
            return None;
        }
        let text = self.text.trim_end().to_string();
        self.text = text.clone();
        self.sent = Some(text.clone());
        Some(crate::xdg::Change { path: self.path.clone(), attr: crate::xdg::Attr::Comment, value: (!text.is_empty()).then_some(text) })
    }
}

/// The checksum line's state.
enum Checksum {
    /// Not a single regular file: no line.
    None,
    /// Not asked for yet.
    Ready,
    Working(std::sync::mpsc::Receiver<Result<String, String>>),
    Done(Result<String, String>),
}

/// Whether `clip` holds the same SHA-256 as `hex`: None when it holds no SHA-256 at all. Taken
/// as `sha256sum` writes it too (digest, then the name), and in either case of letters.
fn compare_digest(hex: &str, clip: Option<&str>) -> Option<bool> {
    let first = clip?.split_whitespace().next()?;
    let first = first.strip_prefix("sha256:").unwrap_or(first);
    (first.len() == 64 && first.bytes().all(|b| b.is_ascii_hexdigit())).then(|| first.eq_ignore_ascii_case(hex))
}

/// SHA-256 of `path` as `sha256sum` prints it, the hex digest alone.
fn sha256(path: &Path) -> Result<String, String> {
    let out = std::process::Command::new("sha256sum").arg("--").arg(path).output().map_err(|e| format!("sha256sum: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    String::from_utf8_lossy(&out.stdout).split_whitespace().next().filter(|h| h.len() == 64).map(str::to_string).ok_or_else(|| "sha256sum gave no digest".into())
}

/// What the window asks for when it closes or a button is pressed.
pub enum Wants {
    Nothing,
    /// "Change..." next to the application that opens it: the Open with window for the file.
    OpenWith(PathBuf),
    /// A box was ticked: give the item these permission bits.
    SetMode(PathBuf, u32),
    /// The comment was changed.
    SetAttr(crate::xdg::Change),
    /// "Edit..." beside the tags: the window for them.
    Tags(Vec<PathBuf>),
}

impl Properties {
    pub fn new(paths: Vec<PathBuf>, date_format: &str) -> Self {
        let mut folders: Vec<PathBuf> = Vec::new();
        let (mut file_bytes, mut file_count) = (0u64, 0u64);
        for p in &paths {
            match std::fs::symlink_metadata(p) {
                Ok(m) if m.is_dir() => folders.push(p.clone()),
                Ok(m) => {
                    file_bytes += m.len();
                    file_count += 1;
                }
                Err(_) => {}
            }
        }
        let has_folders = !folders.is_empty();
        let mut size = DirSize::new();
        if has_folders {
            size.start(folders);
        }
        let single = paths.len() == 1;
        let mime = single.then(|| crate::apps::mime_for(&paths[0])).flatten().filter(|_| file_count == 1);
        let rows = if single { facts(&paths[0], date_format) } else { several(&paths) };
        let editable = single.then(|| std::fs::symlink_metadata(&paths[0]).ok()).flatten().filter(owned_and_not_a_link).map(|m| (paths[0].clone(), m.is_dir()));
        let mode = editable.as_ref().and_then(|(p, _)| mode_of(p)).unwrap_or(0);
        let checksum = if single && std::fs::metadata(&paths[0]).is_ok_and(|m| m.is_file()) { Checksum::Ready } else { Checksum::None };
        let comment = single.then(|| Note::new(&paths[0])).flatten();
        let tracks = if single { crate::tracks::Tracks::of(&paths[0]) } else { crate::tracks::Tracks::None };
        let taggable = paths.iter().all(|p| crate::xdg::writable(p));
        Self { comment, taggable, tracks, paths, rows, folders: size, file_bytes, file_count, has_folders, mime, editable, seen: mode, shown: mode, checksum, clip: None, stops: Stops::default(), writing: false }
    }

    /// Reads the permission bits again; when they changed on disk, the boxes and the lines
    /// that describe them follow.
    fn reread_mode(&mut self) {
        let Some((path, _)) = &self.editable else { return };
        let Some(now) = mode_of(path) else { return };
        if now == self.seen {
            return;
        }
        self.seen = now;
        self.shown = now;
        if let Ok(meta) = std::fs::metadata(path) {
            use std::os::unix::fs::PermissionsExt;
            let full = meta.permissions().mode();
            for (k, v) in &mut self.rows {
                match k.as_str() {
                    "Permissions" => *v = format!("{} ({:o})", rwx(full), full & 0o7777),
                    "Access" => *v = access(&meta),
                    _ => {}
                }
            }
        }
    }

    /// Draws the window; false once it is closed.
    /// The checksum is worked out and the clipboard not yet read for it.
    pub fn wants_clipboard(&self) -> bool {
        matches!(self.checksum, Checksum::Done(Ok(_))) && self.clip.is_none()
    }

    /// The clipboard's text, for `wants_clipboard`.
    pub fn set_clipboard(&mut self, text: Option<String>) {
        self.clip = Some(text);
    }

    pub fn show(&mut self, ctx: &egui::Context, accent: egui::Color32, error: egui::Color32) -> (bool, Wants) {
        let mut open = true;
        let mut close = false;
        let mut wants = Wants::Nothing;
        if self.has_folders && self.folders.poll() {
            ctx.request_repaint();
        }
        if self.has_folders && !self.folders.done {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.reread_mode();
        // Enter and Escape belong to the field while it is written in: they save it or put it
        // back, and close the window only after that.
        let typing = self.writing;
        self.stops.keys(ctx, typing && self.comment.as_ref().is_some_and(|n| n.text.contains('\n')));
        // What there is no room for is gone through a page at a time.
        let page = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::PageDown) as i32 - i.consume_key(egui::Modifiers::NONE, egui::Key::PageUp) as i32);
        if !typing {
            if let Some(n) = &mut self.comment {
                n.reread();
            }
        }
        if let Checksum::Working(rx) = &self.checksum {
            match rx.try_recv() {
                Ok(r) => self.checksum = Checksum::Done(r),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.checksum = Checksum::Done(Err("stopped".into())),
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            }
        }
        let title = match self.paths.as_slice() {
            [one] => format!("{} properties", display_name(one)),
            many => format!("{} items", many.len()),
        };
        egui::Window::new(title)
            .id(egui::Id::new("properties"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                let text = ui.visuals().strong_text_color();
                let label = ui.visuals().weak_text_color();
                // A film with many tracks can be taller than the window: the facts scroll then.
                let room = (ctx.content_rect().height() - 110.0).max(120.0);
                egui::ScrollArea::vertical().max_height(room).show(ui, |ui| {
                    if page != 0 {
                        ui.scroll_with_delta(egui::vec2(0.0, -page as f32 * room * 0.9));
                    }
                    egui::Grid::new("properties-grid").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    let row = |ui: &mut egui::Ui, k: &str, v: &str| {
                        ui.label(egui::RichText::new(k).color(label));
                        ui.add(egui::Label::new(egui::RichText::new(v).color(text)).wrap().selectable(true));
                        ui.end_row();
                    };
                    for (k, v) in &self.rows {
                        row(ui, k, v);
                    }
                    // The size, which for folders keeps counting while the window is open.
                    let (bytes, files) = (self.file_bytes + self.folders.bytes, self.file_count + self.folders.files);
                    let counting = self.has_folders && !self.folders.done;
                    let mut size = format!("{} ({} bytes)", crate::model::human_size(bytes), group(bytes));
                    if self.has_folders {
                        size.push_str(&format!(", {} file{}", group(files), if files == 1 { "" } else { "s" }));
                    }
                    if counting {
                        size.push_str(", counting...");
                    }
                    row(ui, "Size", &size);
                    if let Some(note) = &mut self.comment {
                        ui.label(egui::RichText::new("Comment").color(label));
                        if note.writable {
                            // Enter saves; Shift+Enter is a new line.
                            let field = egui::TextEdit::multiline(&mut note.text)
                                .id(egui::Id::new("properties-comment"))
                                .hint_text("None")
                                .desired_rows(1)
                                .desired_width(360.0)
                                .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter));
                            let r = ui.add(field);
                            let r = self.stops.add(r, ui, accent);
                            if r.has_focus() && ui.input(|i| i.modifiers.is_none() && i.key_pressed(egui::Key::Enter)) {
                                r.surrender_focus();
                            }
                            if typing && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                note.text = note.sent.clone().unwrap_or_else(|| note.seen.clone());
                                r.surrender_focus();
                            } else if !r.has_focus() {
                                if let Some(change) = note.take() {
                                    wants = Wants::SetAttr(change);
                                }
                            }
                            self.writing = r.has_focus();
                        } else {
                            ui.add(egui::Label::new(egui::RichText::new(&note.text).color(text)).wrap().selectable(true));
                        }
                        ui.end_row();
                    }
                    let tags = match self.paths.as_slice() {
                        [one] => crate::xdg::read(one).tags.join(", "),
                        _ => String::new(),
                    };
                    if self.taggable || !tags.is_empty() {
                        ui.label(egui::RichText::new("Tags").color(label));
                        ui.horizontal(|ui| {
                            if !tags.is_empty() {
                                ui.label(egui::RichText::new(&tags).color(text));
                            }
                            if self.taggable && self.stops.add(ui.small_button("Edit..."), ui, accent).clicked() {
                                wants = Wants::Tags(self.paths.clone());
                            }
                        });
                        ui.end_row();
                    }
                    if let Some(mime) = &self.mime {
                        ui.label(egui::RichText::new("Opens with").color(label));
                        ui.horizontal(|ui| {
                            let app = default_app(mime).unwrap_or_else(|| "nothing set".into());
                            ui.label(egui::RichText::new(app).color(text));
                            if self.stops.add(ui.small_button("Change...").on_hover_text("Choose the application, for every file of this type"), ui, accent).clicked() {
                                wants = Wants::OpenWith(self.paths[0].clone());
                            }
                        });
                        ui.end_row();
                    }
                    if !matches!(self.checksum, Checksum::None) {
                        ui.label(egui::RichText::new("SHA-256").color(label));
                        ui.horizontal(|ui| match &self.checksum {
                            Checksum::Ready => {
                                if self.stops.add(ui.small_button("Calculate").on_hover_text("Work out the file's SHA-256 checksum"), ui, accent).clicked() {
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    let path = self.paths[0].clone();
                                    std::thread::spawn(move || {
                                        let _ = tx.send(sha256(&path));
                                    });
                                    self.checksum = Checksum::Working(rx);
                                }
                            }
                            Checksum::Working(_) => {
                                ui.label(egui::RichText::new("calculating...").color(label));
                            }
                            Checksum::Done(Ok(hex)) => {
                                ui.add(egui::Label::new(egui::RichText::new(hex).color(text).monospace().small()).selectable(true));
                                if self.stops.add(ui.small_button("Copy"), ui, accent).clicked() {
                                    ui.ctx().copy_text(hex.clone());
                                }
                                match self.clip.as_ref().map(|c| compare_digest(hex, c.as_deref())) {
                                    Some(Some(true)) => {
                                        ui.label(egui::RichText::new("\u{2714} matches the copied checksum").color(accent));
                                    }
                                    Some(Some(false)) => {
                                        ui.label(egui::RichText::new("\u{2718} does not match the copied checksum").color(error));
                                    }
                                    Some(None) => {
                                        // Copied after the checksum was worked out: looked at again.
                                        if self.stops.add(ui.small_button("Compare").on_hover_text("Compare with a SHA-256 on the clipboard"), ui, accent).clicked() {
                                            self.clip = None;
                                        }
                                    }
                                    None => {}
                                }
                            }
                            Checksum::Done(Err(e)) => {
                                ui.label(egui::RichText::new(e).color(label));
                            }
                            Checksum::None => {}
                        });
                        ui.end_row();
                    }
                    self.tracks.show(ui, &mut self.stops, label, text, accent);
                    if let Some((path, is_dir)) = self.editable.clone() {
                        if let Some(mode) = permission_boxes(ui, &mut self.stops, label, accent, self.shown, is_dir) {
                            self.shown = mode;
                            wants = Wants::SetMode(path, mode);
                        }
                    }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    // Alt+Enter opened it; Enter alone, or Escape, closes it. On one of its buttons
                    // or boxes, Enter is that one's.
                    let on_one = self.stops.any(ui.ctx());
                    let keys = !typing && ui.input(|i| i.key_pressed(egui::Key::Escape) || (i.key_pressed(egui::Key::Enter) && !i.modifiers.alt && !on_one));
                    if self.stops.add(ui.button(egui::RichText::new("Close").color(accent)), ui, accent).clicked() || keys {
                        close = true;
                    }
                });
            });
        if matches!(wants, Wants::OpenWith(_) | Wants::Tags(_)) {
            close = true;
        }
        // Closed with the mouse while the field was still being written in.
        if (close || !open) && matches!(wants, Wants::Nothing) {
            if let Some(change) = self.comment.as_mut().and_then(Note::take) {
                wants = Wants::SetAttr(change);
            }
        }
        (open && !close, wants)
    }
}

fn display_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// 1234567 as "1 234 567": readable digits for the exact byte count.
fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Everything known about one item, in the order shown.
fn facts(path: &Path, date_format: &str) -> Vec<(String, String)> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut put = |k: &str, v: String| rows.push((k.to_string(), v));
    put("Name", display_name(path));
    let Ok(link) = std::fs::symlink_metadata(path) else {
        put("Error", "it can no longer be read".into());
        return rows;
    };
    let meta = std::fs::metadata(path).unwrap_or_else(|_| link.clone());
    let kind = if link.file_type().is_symlink() {
        "Link".to_string()
    } else if meta.is_dir() {
        "Folder".to_string()
    } else {
        let mime = crate::apps::mime_for(path).unwrap_or_default();
        match describe(path) {
            Some(d) if !mime.is_empty() => format!("{d} ({mime})"),
            Some(d) => d,
            None => mime,
        }
    };
    put("Type", kind);
    if link.file_type().is_symlink() {
        let target = std::fs::read_link(path).map(|t| t.display().to_string()).unwrap_or_default();
        let broken = std::fs::metadata(path).is_err();
        put("Points to", if broken { format!("{target} (missing)") } else { target });
    }
    if let Some(parent) = path.parent() {
        put("Location", parent.display().to_string());
    }
    if meta.is_dir() {
        if let Ok(rd) = std::fs::read_dir(path) {
            let n = rd.count();
            put("Contains", format!("{n} item{}", if n == 1 { "" } else { "s" }));
        }
    }
    let when = |t: std::io::Result<std::time::SystemTime>| t.ok().map(|t| crate::model::format_mtime(Some(t), date_format));
    if let Some(t) = when(meta.modified()) {
        put("Modified", t);
    }
    if let Some(t) = when(meta.created()) {
        put("Created", t);
    }
    if let Some(t) = when(meta.accessed()) {
        put("Opened", t);
    }
    put("Owner", format!("{}, group {}", user_name(meta.uid()), group_name(meta.gid())));
    let mode = meta.permissions().mode();
    put("Permissions", format!("{} ({:o})", rwx(mode), mode & 0o7777));
    put("Access", access(&meta));
    if let Some((mount, fs)) = mount_of(path) {
        put("On", format!("{mount} ({fs})"));
    }
    rows
}

/// Whether this user may change the permissions shown: the owner may, and a link has none of
/// its own to change.
fn owned_and_not_a_link(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    !meta.file_type().is_symlink() && meta.uid() == unsafe { libc::getuid() }
}

/// The permission bits of `path` (with setuid, setgid and sticky), not following a link.
fn mode_of(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(path).ok().map(|m| m.permissions().mode() & 0o7777)
}

/// Who is which three bits: the owner the highest, the others the lowest.
const WHO: [(&str, u32); 3] = [("Owner", 6), ("Group", 3), ("Others", 0)];

/// `mode` with one permission bit set or cleared: `what` is 4 to read, 2 to write and 1 to
/// run, for `who` as in `WHO`.
fn with_bit(mode: u32, shift: u32, what: u32, on: bool) -> u32 {
    let bit = what << shift;
    if on {
        mode | bit
    } else {
        mode & !bit
    }
}

/// "Allow running as a program": on, the owner may run it, and so may the group and the others
/// where they may read it; off, nobody may.
pub fn runnable(mode: u32, on: bool) -> u32 {
    if !on {
        return mode & !0o111;
    }
    let mut m = mode | 0o100;
    if mode & 0o040 != 0 {
        m |= 0o010;
    }
    if mode & 0o004 != 0 {
        m |= 0o001;
    }
    m
}

/// The boxes for who may read, write and run (for a folder: open) it, and for a file the one
/// that makes it a program, as rows of the properties grid. Returns the bits a box changed.
fn permission_boxes(ui: &mut egui::Ui, stops: &mut Stops, label: egui::Color32, ring: egui::Color32, mode: u32, is_dir: bool) -> Option<u32> {
    let mut changed = None;
    ui.label(egui::RichText::new("Who may").color(label));
    egui::Grid::new("permission-boxes").num_columns(4).spacing([12.0, 2.0]).show(ui, |ui| {
        ui.label("");
        for what in ["Read", "Write", if is_dir { "Open" } else { "Run" }] {
            ui.label(egui::RichText::new(what).color(label));
        }
        ui.end_row();
        for (who, shift) in WHO {
            ui.label(egui::RichText::new(who).color(label));
            for what in [4, 2, 1] {
                let mut on = mode & (what << shift) != 0;
                if stops.add(ui.checkbox(&mut on, ""), ui, ring).changed() {
                    changed = Some(with_bit(mode, shift, what, on));
                }
            }
            ui.end_row();
        }
    });
    ui.end_row();
    if !is_dir {
        ui.label("");
        let mut on = mode & 0o100 != 0;
        if stops.add(ui.checkbox(&mut on, "Allow running as a program").on_hover_text("Lets it be started like an application"), ui, ring).changed() {
            changed = Some(runnable(mode, on));
        }
        ui.end_row();
    }
    changed
}

/// A selection of several: how many of what, and where when they share a folder.
fn several(paths: &[PathBuf]) -> Vec<(String, String)> {
    let dirs = paths.iter().filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())).count();
    let files = paths.len() - dirs;
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    let mut rows = vec![("Items".to_string(), format!("{}, {}", plural(files, "file"), plural(dirs, "folder")))];
    let first = paths[0].parent();
    if paths.iter().all(|p| p.parent() == first) {
        if let Some(parent) = first {
            rows.push(("Location".into(), parent.display().to_string()));
        }
    }
    rows
}

/// What `file(1)` says the contents are, short.
fn describe(path: &Path) -> Option<String> {
    let out = std::process::Command::new("file").arg("-b").arg(path).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    // The first clause is the kind; the rest is detail the preview already shows.
    let short = text.split(',').next().unwrap_or(&text).trim().to_string();
    (!short.is_empty()).then_some(short)
}

fn rwx(mode: u32) -> String {
    let kind = match mode & 0o170000 {
        0o040000 => 'd',
        0o120000 => 'l',
        _ => '-',
    };
    let mut s = String::from(kind);
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    s
}

/// What you may do with it, in words, for the user running this.
fn access(meta: &std::fs::Metadata) -> String {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mode = meta.permissions().mode();
    let uid = unsafe { libc::getuid() };
    let in_group = meta.gid() == unsafe { libc::getgid() };
    let bits = if uid == 0 {
        7
    } else if meta.uid() == uid {
        (mode >> 6) & 7
    } else if in_group {
        (mode >> 3) & 7
    } else {
        mode & 7
    };
    let mut can = Vec::new();
    if bits & 4 != 0 {
        can.push(if meta.is_dir() { "list" } else { "read" });
    }
    if bits & 2 != 0 {
        can.push(if meta.is_dir() { "add and remove" } else { "change" });
    }
    if bits & 1 != 0 {
        can.push(if meta.is_dir() { "open" } else { "run" });
    }
    if can.is_empty() {
        "You may not use it".into()
    } else {
        format!("You may {}", can.join(", "))
    }
}

fn user_name(uid: u32) -> String {
    let pw = unsafe { libc::getpwuid(uid) };
    if pw.is_null() {
        return uid.to_string();
    }
    unsafe { std::ffi::CStr::from_ptr((*pw).pw_name) }.to_string_lossy().into_owned()
}

fn group_name(gid: u32) -> String {
    let gr = unsafe { libc::getgrgid(gid) };
    if gr.is_null() {
        return gid.to_string();
    }
    unsafe { std::ffi::CStr::from_ptr((*gr).gr_name) }.to_string_lossy().into_owned()
}

/// The mount `path` is on and its filesystem.
fn mount_of(path: &Path) -> Option<(String, String)> {
    let mounts = std::fs::read_to_string("/proc/self/mounts").ok()?;
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    mounts
        .lines()
        .filter_map(|l| {
            let mut f = l.split(' ');
            let (_, mnt, fs) = (f.next()?, f.next()?, f.next()?);
            let mnt = mnt.replace("\\040", " ");
            resolved.starts_with(&mnt).then(|| (mnt, fs.to_string()))
        })
        .max_by_key(|(m, _)| m.len())
}

/// The name of the application set to open this type.
fn default_app(mime: &str) -> Option<String> {
    crate::apps::default_app_name(mime)
}

#[cfg(test)]
mod tests {

    /// The window without a pointer: into the comment and out again, along its buttons and boxes,
    /// and closed.
    #[test]
    fn the_window_works_with_the_keys() {
        use super::{Properties, Wants};
        use crate::xdg::Attr;
        use egui::{Event, Key, Modifiers};
        let d = std::env::temp_dir().join(format!("vx-props-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let file = d.join("notes.txt");
        std::fs::write(&file, "x").unwrap();
        if !crate::xdg::writable(&file) {
            return;
        }
        let ctx = egui::Context::default();
        let mut p = Properties::new(vec![file.clone()], "%Y");
        let frame = |p: &mut Properties, events: Vec<Event>| {
            let (mut open, mut wants) = (true, Wants::Nothing);
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))), events, ..Default::default() };
            let _ = ctx.run_ui(input, |ui| {
                // What is behind it: Tab is not to go there.
                let _ = ui.button("behind");
                (open, wants) = p.show(ui.ctx(), egui::Color32::WHITE, egui::Color32::RED);
            });
            (open, wants)
        };
        let press = |key: Key, modifiers: Modifiers| vec![Event::ModifiersChanged(modifiers), Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }];
        let key = |k: Key| press(k, Modifiers::NONE);
        let text = |t: &str| vec![Event::Text(t.into())];
        frame(&mut p, vec![]);

        // Down goes to the first there is, the comment, and what is typed lands in it.
        frame(&mut p, key(Key::ArrowDown));
        frame(&mut p, text("hello"));
        // Escape there gives back what it was, and does not close the window.
        let (open, wants) = frame(&mut p, key(Key::Escape));
        assert!(open && matches!(wants, Wants::Nothing));
        assert_eq!(p.comment.as_ref().unwrap().text, "");
        // Enter saves it.
        frame(&mut p, press(Key::Tab, Modifiers::SHIFT));
        frame(&mut p, key(Key::Tab));
        assert!(p.writing, "back in the comment");
        frame(&mut p, text("hello"));
        let (open, wants) = frame(&mut p, key(Key::Enter));
        assert!(open);
        let Wants::SetAttr(c) = wants else { panic!("the comment was not saved") };
        assert!(c.attr == Attr::Comment && c.value.as_deref() == Some("hello"));
        crate::xdg::set(&c).unwrap();
        frame(&mut p, vec![]);

        // On from there, past Tags, to a box: Space ticks it.
        let mut boxes = 0;
        for _ in 0..14 {
            frame(&mut p, key(Key::Tab));
            if let (true, Wants::SetMode(at, mode)) = frame(&mut p, key(Key::Space)) {
                assert_eq!(at, file);
                assert_ne!(mode, super::mode_of(&file).unwrap());
                boxes += 1;
                break;
            }
            // "Edit..." and "Change..." close the window for one of their own; here it stays.
        }
        assert_eq!(boxes, 1, "a permission box was reached");
        // Enter on a box is the box's.
        assert!(matches!(frame(&mut p, key(Key::Enter)), (true, Wants::SetMode(..))));

        // Up from the boxes to "Edit...": Enter there asks for the tags' window.
        let mut asked = false;
        for _ in 0..12 {
            frame(&mut p, key(Key::ArrowUp));
            if p.writing {
                break;
            }
            asked = matches!(frame(&mut p, key(Key::Enter)), (false, Wants::Tags(_)));
            if asked {
                break;
            }
        }
        assert!(asked, "Edit... was reached with the arrows");

        // As it opens, Enter closes it, and so does Escape.
        for k in [Key::Enter, Key::Escape] {
            let mut p = Properties::new(vec![file.clone()], "%Y");
            frame(&mut p, vec![]);
            assert!(!frame(&mut p, key(k)).0);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_comment_is_saved_once() {
        let mut n = super::Note { path: "/x/a".into(), seen: "old \n".into(), text: "old \n".into(), sent: None, writable: true };
        assert_eq!(n.take(), None, "looked at, not changed");
        n.text = "new\n".into();
        assert_eq!(n.take().unwrap().value.as_deref(), Some("new"));
        assert_eq!(n.take(), None, "asked for already");
        n.text = String::new();
        assert_eq!(n.take().unwrap().value, None, "emptied: taken away");
    }

    /// A copied SHA-256 is found in either case of letters and as sha256sum writes it.
    #[test]
    fn a_copied_checksum_is_compared() {
        let hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(super::compare_digest(hex, Some(hex)), Some(true));
        assert_eq!(super::compare_digest(hex, Some(&format!("  {}  file.iso\n", hex.to_uppercase()))), Some(true));
        assert_eq!(super::compare_digest(hex, Some(&format!("sha256:{hex}"))), Some(true));
        assert_eq!(super::compare_digest(hex, Some(&hex.replace('b', "c"))), Some(false));
        assert_eq!(super::compare_digest(hex, Some("hello")), None);
        assert_eq!(super::compare_digest(hex, None), None);
    }
    use super::*;

    #[test]
    fn permissions_and_numbers_read_as_people_write_them() {
        assert_eq!(rwx(0o100644), "-rw-r--r--");
        assert_eq!(rwx(0o040755), "drwxr-xr-x");
        assert_eq!(group(1234567), "1 234 567");
        assert_eq!(group(12), "12");
    }

    #[test]
    fn permission_bits_are_ticked_one_at_a_time() {
        // Group may write; others may no longer read.
        assert_eq!(with_bit(0o644, 3, 2, true), 0o664);
        assert_eq!(with_bit(0o644, 0, 4, false), 0o640);
        // The owner's run bit, kept apart from the rest and from setuid.
        assert_eq!(with_bit(0o4644, 6, 1, true), 0o4744);
        // Allowed to run: whoever may read may run; taken away: nobody may.
        assert_eq!(runnable(0o644, true), 0o755);
        assert_eq!(runnable(0o600, true), 0o700);
        assert_eq!(runnable(0o640, true), 0o750);
        assert_eq!(runnable(0o755, false), 0o644);
    }

    #[test]
    fn a_checksum_is_the_digest_alone() {
        let path = std::env::temp_dir().join(format!("vx-sha-{}", std::process::id()));
        std::fs::write(&path, "abc").unwrap();
        assert_eq!(super::sha256(&path).as_deref(), Ok("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_file_has_its_facts() {
        let dir = std::env::temp_dir().join("vantaexplorer-props");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"hello").unwrap();
        let rows = facts(&dir.join("a.txt"), "%Y");
        let get = |k: &str| rows.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("Name").as_deref(), Some("a.txt"));
        assert!(get("Permissions").is_some_and(|p| p.starts_with("-rw")));
        assert!(get("Access").is_some_and(|a| a.contains("read")));
        assert_eq!(get("Location"), Some(dir.display().to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
