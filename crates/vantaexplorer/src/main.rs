//! Vanta Explorer.
//!
//! Rendering: winit window on an ash-owned scRGB swapchain, egui composited through our own
//! present shader (see vk.rs). The Vulkan WSI tags the surface itself from the swapchain
//! colorspace (observed on NVIDIA), and manual wp-color-management tagging on top is a fatal
//! protocol error; HDR<->SDR switching recreates the swapchain instead.

mod actions;
mod admin;
mod apps;
mod archive;
mod batchrename;
mod browser;
mod colstate;
mod contents;
mod convert;
mod columns;
mod ctl;
mod probe;
mod chooser;
mod config;
mod dir_size;
mod diskmap;
mod help;
mod here;
mod order;
mod palette;
mod paper;
mod docs;
mod drives;
mod editor;
mod fileops;
mod filter;
mod folder_kind;
mod glyph;
mod groups;
mod hdrmon;
mod icons;
mod keys;
mod model;
mod mounting;
mod office;
mod panes;
mod peek;
mod preview;
mod props;
mod recent;
mod settings;
mod settings_file;
mod settings_ui;
mod sidebar;
mod stops;
mod text;
mod thumbs;
mod trash_age;
mod tags;
mod tracks;
mod trashing;
mod tree;
mod views;
mod windows;
mod xdg;
mod vk;
mod watch;

use vanta_wl::dnd;
use anyhow::{anyhow, Context, Result};
use egui_ash_renderer::{Options, RenderMode};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

/// egui hands back `Duration::MAX` for "nothing scheduled"; clamp before adding to an
/// Instant so we do not overflow.
fn deadline(after: Duration) -> Instant {
    Instant::now() + after.min(Duration::from_secs(3600))
}

fn main() -> Result<()> {
    // Thumbnails and previews are decoded on worker threads a few megabytes at a time; above
    // glibc's default threshold those come from per-thread heaps that keep what is freed. Mapped
    // instead, they go back to the system when done.
    unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024) };
    // Started by polkit as root for an administrator tab: the helper, and nothing else.
    if std::env::args().nth(1).as_deref() == Some(admin::HELPER_FLAG) {
        admin::helper_main();
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Crashes must never be silent: the app is usually launched from a keybind, so stderr
    // goes nowhere. Every panic lands in ~/.local/state/vantaexplorer/panic.log with a backtrace.
    std::panic::set_hook(Box::new(|info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let msg = format!(
            "==== {} ====\n{info}\n{bt}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        );
        eprintln!("{msg}");
        if let Some(dir) = model::state_dir() {
            let _ = std::fs::create_dir_all(&dir);
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("panic.log"))
            {
                let _ = f.write_all(msg.as_bytes());
            }
        }
    }));

    if std::env::args().skip(1).any(|a| a == "-h" || a == "--help") {
        println!("{}", usage());
        return Ok(());
    }

    // `vantaexplorer ctl <command>`: say it to a window that is open, and leave.
    if std::env::args().nth(1).as_deref() == Some("ctl") {
        std::process::exit(ctl::run(&std::env::args().skip(2).collect::<Vec<_>>()));
    }

    let probe = std::env::args().any(|a| a == "--probe");

    // `--apps-probe <file>`: list Open With candidates for a file, default first.
    if let Some(i) = args_probe(&std::env::args().collect::<Vec<_>>(), "--apps-probe") {
        let all: Vec<String> = std::env::args().collect();
        for path in &all[i + 1..] {
            let p = std::path::Path::new(path);
            println!("{path}  ({})", apps::mime_for(p).unwrap_or_default());
            for a in apps::candidates(p) {
                println!("  {} [{}]", a.name, a.desktop_id);
            }
        }
        // Several files: also what takes all of them, which is what "Open with" offers then.
        if all.len() > i + 2 {
            let paths: Vec<std::path::PathBuf> = all[i + 1..].iter().map(std::path::PathBuf::from).collect();
            println!("all of them:");
            for a in apps::candidates_for(&paths) {
                println!("  {} [{}]", a.name, a.desktop_id);
            }
        }
        return Ok(());
    }

    // `--doc-probe <file>`: exercise the document renderer without the UI, mirroring
    // vanta-hdr's probe binary. Diagnosis beats guessing when a preview looks wrong.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--doc-probe") {
        for path in &args[i + 1..] {
            let p = std::path::Path::new(path);
            let t = std::time::Instant::now();
            match docs::render(p, 2048, 0) {
                Ok(docs::DocContent::Raster { img, .. }) => println!(
                    "{path}: raster {}x{} in {:?}",
                    img.width(),
                    img.height(),
                    t.elapsed()
                ),
                Ok(docs::DocContent::Text(job)) => println!(
                    "{path}: text, {} chars, {} sections in {:?}",
                    job.text.len(),
                    job.sections.len(),
                    t.elapsed()
                ),
                Ok(docs::DocContent::Rich(doc)) => {
                    let count = |f: fn(&office::Block) -> bool| doc.blocks.iter().filter(|b| f(b)).count();
                    let rows: usize = doc.blocks.iter().map(|b| if let office::Block::Sheet(s) = b { s.rows.len() } else { 0 }).sum();
                    println!(
                        "{path}: document, {} paragraphs, {} tables, {rows} sheet rows, {} pictures{} in {:?}",
                        count(|b| matches!(b, office::Block::Para(_))),
                        count(|b| matches!(b, office::Block::Table(_))),
                        doc.images.len(),
                        doc.sheets.as_ref().map(|s| format!(", sheets {}", s.join(", "))).unwrap_or_default()
                            + &doc.slides.as_ref().map(|s| format!(", {} slides", s.len())).unwrap_or_default(),
                        t.elapsed()
                    );
                }
                Err(e) => println!("{path}: FAILED: {e}"),
            }
        }
        return Ok(());
    }

    // `--choose`: be the window another program's "open" or "save" gets (see chooser.rs). The
    // request is JSON on standard input; the answer goes to standard output as the window closes.
    let choosing = if args.iter().any(|a| a == "--choose") {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text).context("read the request")?;
        let request: chooser::Request = serde_json::from_str(&text).context("the request is not the JSON --choose expects")?;
        Some((chooser::State::new(request), chooser::Prefs::load()))
    } else {
        None
    };

    let event_loop = EventLoop::new().context("create event loop")?;
    event_loop.set_control_flow(ControlFlow::Poll);

    let (cfg, prefs) = config::load();
    // `vantaexplorer <path>`: the first argument that is not a flag (the probes have returned).
    // `--here` asks Hyprland for the terminal in front and opens the folder its shell is in, or
    // the home folder when there is none, as if that folder had been named.
    let here = args.iter().any(|a| a == "--here").then(|| here::folder().unwrap_or_else(panes::home_dir));
    let start_folder = here
        .map(|d| d.to_string_lossy().into_owned())
        .or_else(|| args.iter().skip(1).find(|a| !a.starts_with("--")).cloned())
        .filter(|_| choosing.is_none());
    let session = if choosing.is_none() && start_folder.is_none() { panes::lock_session() } else { None };
    // The chooser is one pane on the folder it was asked for, with its own few preferences; it
    // neither reads nor writes the file manager's session.
    let ws = match &choosing {
        Some((state, remembered)) => {
            let mut ws = panes::Workspace::single(remembered.start_folder(&state.request, panes::home_dir()));
            ws.preview_open = remembered.preview_open;
            ws.preview_w = remembered.preview_w;
            ws.sidebar_width = remembered.sidebar_width;
            let pane = ws.active_pane();
            pane.zoom = remembered.zoom;
            pane.tree = remembered.tree;
            pane.show_hidden = remembered.show_hidden;
            ws
        }
        // Only the first window started without a folder keeps the session (see `session`):
        // a window opened on a folder, or a second one, starts on its own and saves nothing, so
        // it can never overwrite the tabs of the window that does.
        None if start_folder.is_some() => panes::single_like_session(panes::home_dir()),
        None => match &session {
            Some(_) => panes::load(panes::home_dir()),
            None => panes::single_like_session(panes::home_dir()),
        },
    };
    let (chooser, chooser_prefs) = match choosing {
        Some((state, remembered)) => (Some(state), remembered),
        None => (None, chooser::Prefs::default()),
    };
    if chooser.is_none() {
        thumbs::clean_cache();
        archive::clean_cache();
    }
    // The chooser reads the folders' views and never writes them; what it remembers itself is
    // its fallback. A first start seeds the views with what the panes show, so nothing changes.
    let views = match &chooser {
        Some(_) => views::Views::load(false, views::Look { zoom: chooser_prefs.zoom, tree: chooser_prefs.tree, groups: false }, &[]),
        None => {
            let seed: Vec<_> = ws.panes.iter().map(|p| (p.tab_ref().path().to_path_buf(), p.look())).collect();
            views::Views::load(true, views::Look::list(panes::DEFAULT_ZOOM), &seed)
        }
    };
    let theme = browser::Theme::from_config(&cfg);
    docs::set_text_color(theme.text);
    let icons = icons::IconCache::new(prefs.icon_themes.clone(), cfg.square, theme.folder);
    fileops::set_keep_dates(prefs.keep_dates);
    if chooser.is_none() && !probe {
        trash_age::set(prefs.trash_max_age);
    }
    model::set_folders_first(prefs.folders_first);
    columns::update_fill(prefs.folder_sizes, &prefs.columns);
    office::set_number_locale(&prefs.number_locale);
    let mut app = App {
        probe,
        state: None,
        theme,
        cfg,
        watcher: config::Watcher::new(),
        icons,
        settings: prefs,
        ws,
        drives: drives::Drives::new(),
        watch: watch::Watch::new(),
        sidebar: sidebar::Sidebar::new(),
        preview: preview::Preview::new(),
        ops_state: OpsState {
            ops: fileops::FileOps::new(),
            active: Vec::new(),
            drop_menu: None,
            pending_conflict: None,
            pending_error: None,
            clipboard: None,
            pastable: None,
            open_with: None,
            properties: None,
            tags: None,
            convert: None,
            batch_rename: None,
            renamed: None,
            palette: None,
            palette_fire: None,
            palette_release: None,
            preview_focused: false,
            preview_rect: None,
            pending_delete: None,
            undo: Vec::new(),
            redo: Vec::new(),
            reversing: std::collections::HashMap::new(),
            toast: None,
            admin_wanted: None,
            editor: None,
            editor_prompt: None,
            edit_next: false,
            close_now: false,
            refresh_preview: false,
            views,
            mount_dialog: None,
            unmount_next: None,
        },
        thumbs: std::cell::RefCell::new(thumbs::Thumbs::new()),
        dir_size: dir_size::DirSize::new(),
        font_family: None,
        needs_draw: false,
        paste_key: false,
        winit_mods: Default::default(),
        last_draw: Instant::now(),
        egui_repaint_at: Instant::now(),
        input_at: None,
        latency_probe: std::env::var_os("VANTAEXPLORER_LATENCY").is_some(),
        events_since_draw: 0,
        focused: true,
        last_session_save: Instant::now(),
        session_heir: (session.is_none() && start_folder.is_none() && chooser.is_none()).then(Instant::now),
        windows: chooser.is_none().then(windows::Listener::new),
        session,
        chooser,
        chooser_prefs,
        exit_code: 0,
    };
    // The chooser borrows the file manager's places; rearranging them there is not saved.
    app.sidebar.persist = app.chooser.is_none();
    // `vantaexplorer <path>`: open THAT, not whatever the last session had. This is what every
    // "Open in Vanta Explorer" from another program, `Exec=vantaexplorer %f` in the .desktop entry, and
    // `xdg-mime default vantaexplorer.desktop inode/directory` all go through, without it they
    // launch the app and then silently show the wrong folder. A file argument opens its
    // parent with the file selected. Probe flags have already returned above, so anything
    // left that does not start with `--` is the path.
    if let Some(arg) = &start_folder {
        let target = std::fs::canonicalize(arg).unwrap_or_else(|_| std::path::PathBuf::from(arg));
        let (dir, reveal) = if target.is_dir() || tags::is_gathered(&target) {
            (Some(target), None)
        } else if target.is_file() {
            (
                target.parent().map(std::path::Path::to_path_buf),
                target.file_name().map(|n| n.to_string_lossy().into_owned()),
            )
        } else {
            log::warn!("start path does not exist: {}", target.display());
            (None, None)
        };
        if let Some(dir) = dir {
            // A window of its own on that folder: its history starts there.
            let tab = app.ws.active_pane().tab();
            *tab = panes::Tab::new(dir);
            tab.pending_reveal = reveal;
        }
    }
    event_loop.run_app(&mut app).context("run event loop")?;
    // The chooser's answer is its exit code as well as its output: 0 chosen, 1 cancelled.
    if app.exit_code != 0 {
        std::process::exit(app.exit_code);
    }
    Ok(())
}

/// File-operation state that travels together: the worker handle, the progress mirrors,
/// a blocked conflict prompt, and the app-internal clipboard.
/// What the destructive confirmation modal is asking about.
enum Confirm {
    Delete(Vec<std::path::PathBuf>),
    EmptyTrash,
}

struct OpsState {
    ops: fileops::FileOps,
    active: Vec<OpUi>,
    /// (op, name, both are folders, more may follow, answer)
    pending_conflict: Option<(
        u64,
        String,
        bool,
        bool,
        std::sync::mpsc::Sender<fileops::ConflictAnswer>,
    )>,
    /// An item of a copy or move failed: (op, item, error, answer).
    pending_error: Option<(u64, String, String, std::sync::mpsc::Sender<fileops::ErrorAnswer>)>,
    drop_menu: Option<(Vec<std::path::PathBuf>, std::path::PathBuf, egui::Pos2)>,
    clipboard: Option<(Vec<std::path::PathBuf>, bool)>,
    /// A picture or text on the clipboard (and no files): pasted as a new file.
    pastable: Option<vanta_wl::dnd::Pastable>,
    open_with: Option<OpenWithState>,
    /// The Properties window, when one is open.
    properties: Option<props::Properties>,
    /// The window for tags.
    tags: Option<tags::Window>,
    /// "Convert to...": the format and size for the pictures marked.
    convert: Option<convert::Window>,
    /// Renaming several at once (F2 with more than one selected).
    batch_rename: Option<batchrename::State>,
    /// The names a batch rename gave, to select once the folder shows them.
    renamed: Option<Vec<std::path::PathBuf>>,
    /// Ctrl+Shift+P, while it is open.
    palette: Option<palette::Palette>,
    /// A command chosen in the palette, pressed at the start of the next frame.
    palette_fire: Option<palette::Fire>,
    palette_release: Option<palette::Release>,
    /// Ctrl+Right from the rightmost pane: the keys scroll the preview and turn its pages.
    preview_focused: bool,
    /// Where the preview was drawn last frame, if it was.
    preview_rect: Option<egui::Rect>,
    /// Paths awaiting a "really delete permanently?" answer, plus which button the keyboard
    /// has selected (false = Cancel, the deliberate default).
    pending_delete: Option<(Confirm, bool)>,
    /// Undo/redo stacks. An entry is only pushed once its operation reports Done, so a
    /// cancelled or failed op never becomes something you can "undo".
    undo: Vec<fileops::UndoRecord>,
    redo: Vec<fileops::UndoRecord>,
    /// Ops in flight that are themselves an undo or redo, so their Done lands on the opposite
    /// stack, otherwise Ctrl+Z would toggle the same operation forever.
    reversing: std::collections::HashMap<u64, Reversal>,
    /// Short-lived status-bar message after an undo/redo.
    toast: Option<(String, std::time::Instant)>,
    /// A folder to open in a new administrator tab, asked for this frame.
    admin_wanted: Option<std::path::PathBuf>,
    /// A file open for editing in the preview pane.
    editor: Option<editor::Editor>,
    /// A question about the edits: unsaved when leaving, or changed on disk at save.
    editor_prompt: Option<EditorPrompt>,
    /// Ctrl+E opened the preview; the editor opens in it on the next frame.
    edit_next: bool,
    /// The window was asked to close and the edits are settled: close it now.
    close_now: bool,
    /// A file was saved or reloaded in the editor: the preview reads it again.
    refresh_preview: bool,
    /// Each folder's view (list, tree or grid, and its size).
    views: views::Views,
    /// A drive's passphrase being asked for, or whether to mount it read-only.
    mount_dialog: Option<mounting::dialog::Dialog>,
    /// A drive to unmount once Explorer has let go of it: its tabs have been moved, and the
    /// next turn of the loop drops the folder watches and the rest before the unmount starts.
    unmount_next: Option<mounting::Request>,
}

#[derive(Clone, Copy, PartialEq)]
enum EditorAsk {
    /// Unsaved edits, and the editor is being left.
    Unsaved,
    /// The file changed on disk since it was opened, and Save was pressed.
    Conflict,
}

/// A question about the edits, and what was being done when it came up.
#[derive(Clone, Copy)]
struct EditorPrompt {
    ask: EditorAsk,
    /// Another file was chosen, or the preview closed: Cancel goes back to the file.
    moved: bool,
    /// The window is closing: it closes once the question is answered (unless cancelled).
    close: bool,
    /// The editor itself is being left (Cancel, Escape).
    leave: bool,
}

/// State of the "Open with..." modal.
struct OpenWithState {
    paths: Vec<std::path::PathBuf>,
    search: String,
    apps: Vec<apps::AppEntry>,
    /// Show only the applications that say they handle this kind of file.
    relevant_only: bool,
    /// The first half of the type, such as "image".
    major: Option<String>,
    /// The files' whole type, such as "text/plain"; empty when they are of several.
    mime: String,
    /// Make the application picked the default for the type, as well as opening the file in it.
    make_default: bool,
    /// The application the keys are on, among those shown.
    cursor: usize,
}

/// Which stack an in-flight reversal's result belongs on.
#[derive(Clone, Copy, PartialEq)]
enum Reversal {
    Undo,
    Redo,
}

/// UI-side mirror of a running file operation.
struct OpUi {
    id: u64,
    kind: fileops::OpKind,
    total_bytes: u64,
    total_items: u64,
    bytes_done: u64,
    items_done: u64,
    current: String,
    error: Option<String>,
    /// The operation went through, but `error` lists what it left out: shown until dismissed.
    finished: bool,
    /// Waiting behind others on the same drive; not started yet.
    queued: bool,
    paused: bool,
    /// Bytes a second, smoothed, and the last reading it was worked out from.
    rate: f64,
    last: Option<(std::time::Instant, u64)>,
    /// The folder it failed in, for opening it as administrator when rights were missing.
    folder: Option<std::path::PathBuf>,
}

impl OpUi {
    fn new(id: u64, kind: fileops::OpKind, total_items: u64) -> Self {
        Self { id, kind, total_bytes: 0, total_items, bytes_done: 0, items_done: 0, current: String::new(), error: None, finished: false, queued: true, paused: false, rate: 0.0, last: None, folder: None }
    }

    /// Takes in a new count of bytes done, and works out the speed from it: a reading at least
    /// a quarter second after the last one, blended into what was known, so one slow file does
    /// not make the estimate jump.
    fn progress(&mut self, bytes: u64, now: std::time::Instant) {
        self.bytes_done = bytes;
        if self.paused {
            self.last = Some((now, bytes));
            return;
        }
        match self.last {
            None => self.last = Some((now, bytes)),
            Some((at, was)) => {
                let dt = now.duration_since(at).as_secs_f64();
                if dt >= 0.25 {
                    let now_rate = bytes.saturating_sub(was) as f64 / dt;
                    self.rate = if self.rate == 0.0 { now_rate } else { self.rate * 0.75 + now_rate * 0.25 };
                    self.last = Some((now, bytes));
                }
            }
        }
    }

    /// "1.2 GiB of 4.0 GiB · 118.4 MiB/s · 25 s left", as far as it is known.
    fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.total_bytes > 0 {
            parts.push(format!("{} of {}", model::human_size(self.bytes_done), model::human_size(self.total_bytes)));
        } else if self.total_items > 1 {
            parts.push(format!("{} of {}", self.items_done, self.total_items));
        }
        if self.paused {
            parts.push("paused".into());
        } else if self.rate > 1.0 && self.total_bytes > 0 {
            parts.push(format!("{}/s", model::human_size(self.rate as u64)));
            let left = self.total_bytes.saturating_sub(self.bytes_done) as f64 / self.rate;
            parts.push(time_left(left));
        }
        parts.join(" · ")
    }
}

/// "25 s left", "4 min left", "1 h 12 min left".
fn time_left(secs: f64) -> String {
    let s = secs.round() as u64;
    if s < 60 {
        format!("{} s left", s.max(1))
    } else if s < 3600 {
        format!("{} min left", s.div_ceil(60))
    } else {
        format!("{} h {} min left", s / 3600, (s % 3600) / 60)
    }
}

struct Gfx {
    // FIELD ORDER IS LOAD-BEARING: Rust drops in declaration order, and the Vulkan objects
    // reference the winit window's wl_surface. With `window` first, the surface was torn
    // down before vkDestroySurfaceKHR ran, and the NVIDIA driver segfaulted marshalling on
    // the dead connection during App drop (coredump: wl_proxy_marshal <- nvidia-glcore <-
    // drop_glue<Renderer>). GPU objects first, the window LAST.
    egui_renderer: egui_ash_renderer::Renderer<egui_ash_renderer::allocator::DefaultAllocator>,
    renderer: vk::Renderer,
    egui_ctx: egui::Context,
    egui_winit: egui_winit::State,
    hdr: hdrmon::HdrMonitor,
    /// Dragging files out to other apps, and taking drops from them. None if the compositor
    /// lacks the globals, the app works fine without it, you just cannot drag in or out.
    /// Drops before `window`, like the rest.
    dnd: Option<dnd::Dnd>,
    /// A drag from another window is over ours (see `feed_incoming_drag`).
    incoming_drag: bool,
    /// The drag payload egui holds was put there for that drag, not by a drag between panes.
    incoming_payload: bool,
    /// A drop was handed to egui last frame: whatever nothing took is cleared next frame.
    drop_cleanup: bool,
    /// The modifiers to give back after a drop that had to pretend Ctrl was held.
    restore_modifiers: Option<egui::Modifiers>,
    /// Clipboard text read at Ctrl+V, handed to egui as a paste at the next frame.
    pending_paste: Option<String>,
    /// A drag of ours went to the compositor while this button was down: egui is told it was
    /// let go, away from the window.
    release_after_drag: Option<egui::PointerButton>,
    window: Arc<Window>,
}

struct App {
    probe: bool,
    state: Option<Gfx>,
    cfg: config::Config,
    theme: browser::Theme,
    watcher: config::Watcher,
    settings: settings::Settings,
    ws: panes::Workspace,
    drives: drives::Drives,
    watch: watch::Watch,
    icons: icons::IconCache,
    sidebar: sidebar::Sidebar,
    preview: preview::Preview,
    ops_state: OpsState,
    thumbs: std::cell::RefCell<thumbs::Thumbs>,
    dir_size: dir_size::DirSize,
    font_family: Option<String>,
    /// Ctrl+V seen on the raw winit event, before egui-winit swallows it.
    ///
    /// Pasting FILES has nothing to do with text on the system clipboard, but it used to
    /// depend on it: egui-winit only emits Event::Paste if it can READ the clipboard, and
    /// when that read fails the event never arrives and paste silently does nothing. The
    /// file clipboard is our own state, so the keystroke is detected directly instead.
    paste_key: bool,
    /// Modifier state from winit, for the above. Same source egui-winit itself uses.
    winit_mods: winit::keyboard::ModifiersState,
    /// Set by input events; consumed by about_to_wait, which draws directly.
    needs_draw: bool,
    /// When the last frame was drawn, for the software frame cap (see about_to_wait).
    last_draw: Instant,
    /// When egui wants its next frame. egui is immediate-mode: hover fades and click
    /// feedback need a follow-up frame, and egui asks for it via `repaint_delay`.
    ///
    /// This MUST be a reason to draw, not merely a sleep hint. Treating it as a hint alone
    /// deadlocks the loop: egui says "repaint now", nothing else is dirty so we never draw,
    /// the value is never refreshed, and we spin at 100% CPU forever, which starves input
    /// handling and is what made the UI feel frozen unless the mouse kept moving.
    egui_repaint_at: Instant,
    /// When the current input burst arrived, for the VANTAEXPLORER_LATENCY probe.
    input_at: Option<Instant>,
    /// VANTAEXPLORER_LATENCY=1 logs input-to-present timing at debug level.
    latency_probe: bool,
    /// Window focus. egui's cosmetic repaints (cursor blink, hover fades) are suppressed
    /// while unfocused: a hidden window that keeps drawing is what runs the swapchain dry
    /// and triggers the acquire hang in the first place.
    focused: bool,
    /// Layout used to persist only on clean close; with the app still crash-prone that lost
    /// the session every time, so it also saves on a slow timer.
    last_session_save: Instant,
    /// Held by the one window that keeps the session; None: this window saves nothing.
    session: Option<panes::SessionLock>,
    /// Whether this window may take the session over when the window keeping it closes: one
    /// started without a folder, not choosing a file. When it last tried.
    session_heir: Option<Instant>,
    /// How many input events piled up since the last frame, if this climbs, we are behind.
    events_since_draw: u32,
    /// Set when the window is choosing a file for another program (`--choose`).
    chooser: Option<chooser::State>,
    /// What the chooser remembers between uses; written when it closes.
    chooser_prefs: chooser::Prefs,
    /// What the process exits with once the event loop has ended.
    exit_code: i32,
    /// Where other Explorer windows reach this one (`windows`). None in the chooser.
    windows: Option<windows::Listener>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        match self.init(event_loop) {
            Ok(gfx) => {
                apply_font(&gfx.egui_ctx, &self.cfg, &mut self.font_family);
                vanta_ui::theme::apply_visuals(&gfx.egui_ctx, &self.cfg.colors);
                self.state = Some(gfx);
            }
            Err(e) => {
                if !e.to_string().contains("__probe_done__") {
                    eprintln!("vantaexplorer: initialisation failed: {e:#}");
                }
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(gfx) = &mut self.state else { return };

        if matches!(
            event,
            WindowEvent::MouseInput { .. } | WindowEvent::CursorMoved { .. }
        ) && self.latency_probe
            && self.input_at.is_none()
        {
            self.input_at = Some(Instant::now());
        }
        // Ctrl with C, X or V as a key of one's own, taken from its command, or the key Settings
        // waits for (`keys`): egui-winit makes the keystroke Copy, Cut or Paste, so it is told
        // apart here or not at all.
        if let WindowEvent::KeyboardInput { event: key, .. } = &event {
            if key.state == winit::event::ElementState::Pressed && self.winit_mods.control_key() {
                if let Some(letter) = clipboard_letter(key) {
                    let chord = keys::Chord { key: letter, ctrl: true, alt: self.winit_mods.alt_key(), shift: self.winit_mods.shift_key() };
                    match keys::clipboard_key(chord) {
                        keys::Clip::Own => {
                            self.needs_draw = true;
                            return;
                        }
                        keys::Clip::Gone => return,
                        keys::Clip::Default => {}
                    }
                }
            }
        }
        // BEFORE egui-winit: it intercepts Ctrl+V and returns without emitting a key event,
        // so this is the only place the keystroke is still visible as itself.
        match &event {
            WindowEvent::ModifiersChanged(m) => self.winit_mods = m.state(),
            // Ctrl+Alt+C, copy path (Dolphin's key). egui-winit turns every Ctrl+C, Alt or not,
            // into the same Copy event, and egui's own idea of Alt can be stale (Alt pressed
            // here, released in another window during a compositor shortcut). winit's state is
            // the compositor's own, sent again each time the window gets the keyboard, so the
            // two are told apart here, by the keystroke itself.
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state == winit::event::ElementState::Pressed
                    && self.winit_mods.control_key()
                    && self.winit_mods.alt_key()
                    && !self.winit_mods.shift_key()
                    && (matches!(&key.logical_key, winit::keyboard::Key::Character(c) if c.eq_ignore_ascii_case("c"))
                        || key.physical_key == winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyC)) =>
            {
                gfx.egui_ctx.data_mut(|d| d.insert_temp(egui::Id::new(browser::COPY_PATH_KEY), true));
                self.needs_draw = true;
            }
            // The Menu key, which egui has no key for: the context menu, as F10 opens it.
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state == winit::event::ElementState::Pressed
                    && key.logical_key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::ContextMenu) =>
            {
                gfx.egui_ctx.data_mut(|d| d.insert_temp(egui::Id::new(browser::MENU_KEY), true));
                self.needs_draw = true;
            }
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state == winit::event::ElementState::Pressed
                    && self.winit_mods.control_key()
                    && !self.winit_mods.alt_key() =>
            {
                use winit::keyboard::Key;
                let is_v = match &key.logical_key {
                    Key::Character(c) => c.eq_ignore_ascii_case("v"),
                    _ => false,
                } || matches!(
                    key.physical_key,
                    winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyV)
                );
                if is_v {
                    // Ctrl+Shift+V pastes links instead, told apart here for the same reason as
                    // Ctrl+Alt+C: egui-winit makes both keystrokes the same Paste event.
                    if self.winit_mods.shift_key() {
                        gfx.egui_ctx.data_mut(|d| d.insert_temp(egui::Id::new(browser::PASTE_LINK_KEY), true));
                    } else {
                        self.paste_key = true;
                    }
                    self.needs_draw = true;
                    // Text for a text field. egui-winit's own clipboard is off (see vanta_wl::dnd), so
                    // the paste event is ours to make.
                    gfx.pending_paste = gfx.dnd.as_mut().and_then(|d| d.clipboard()).filter(|t| !t.is_empty());
                }
            }
            _ => {}
        }
        let response = gfx.egui_winit.on_window_event(&gfx.window, &event);
        if response.repaint {
            // The Wayland on-demand-render trap, via winit: request_redraw() waits for a frame
            // callback, which only arrives after a commit, and we only commit when we draw.
            // Deadlock. So we never trust RedrawRequested; about_to_wait draws instead.
            //
            // Do NOT draw here: a draw blocks on vsync (a whole frame period), and this runs once
            // per event. A cursor sweep emits thousands of CursorMoved, which then queues
            // seconds of backlog. about_to_wait runs once per drained batch, which is the
            // correct place.
            self.needs_draw = true;
            self.events_since_draw += 1;
        }

        match event {
            WindowEvent::CursorMoved { position, .. } => {
                // An internal drag that wanders outside the window becomes a real Wayland
                // drag, so it can land in another application.
                //
                // The trigger is the POSITION, not CursorLeft: while a button is held the
                // compositor keeps delivering pointer events to the grabbing surface, so no
                // leave event arrives. The button still being down is exactly why this works
                //, the implicit grab, and the serial we recorded from its press, are still
                // valid.
                let size = gfx.window.inner_size();
                let outside = position.x < 0.0
                    || position.y < 0.0
                    || position.x > size.width as f64
                    || position.y > size.height as f64;
                if outside {
                    let payload = gfx.egui_ctx.memory(|m| {
                        m.data
                            .get_temp::<browser::DragPayload>(egui::Id::new("dnd"))
                    });
                    if let Some(payload) = payload {
                        if let Some(d) = &mut gfx.dnd {
                            d.start(&payload.source_paths, payload.secondary);
                            if d.in_flight() {
                                // The gesture belongs to the compositor now. Drop our own
                                // copy, or a later release inside the window would fire a
                                // second, bogus internal drop.
                                gfx.egui_ctx.memory_mut(|m| {
                                    m.data.remove_temp::<browser::DragPayload>(
                                        egui::Id::new("dnd"),
                                    )
                                });
                                // The release of the button goes to the compositor, never to
                                // us: egui would hold it down for good, and with a button held
                                // it hovers nothing, so no later drop could land here.
                                gfx.release_after_drag = Some(if payload.secondary {
                                    egui::PointerButton::Secondary
                                } else {
                                    egui::PointerButton::Primary
                                });
                                self.needs_draw = true;
                            }
                        }
                    }
                }
            }
            WindowEvent::Focused(f) => {
                self.focused = f;
                // Repaint once on both edges so focus styling and any missed state catch up.
                self.needs_draw = true;
            }
            WindowEvent::Occluded(occluded) => {
                if !occluded {
                    self.needs_draw = true;
                }
            }
            WindowEvent::CloseRequested => {
                match &mut self.chooser {
                    // Closing the chooser is saying no; about_to_wait answers and leaves.
                    Some(c) => c.cancel(),
                    None if self.ops_state.editor.as_ref().is_some_and(|e| e.dirty()) => {
                        // Unsaved edits: ask first; the window closes once they are settled.
                        self.ops_state.editor_prompt = Some(EditorPrompt { ask: EditorAsk::Unsaved, moved: false, close: true, leave: true });
                        self.needs_draw = true;
                        gfx.window.request_redraw();
                    }
                    None => {
                        if self.session.is_some() {
                            panes::save(&self.ws, true);
                        }
                        event_loop.exit();
                    }
                }
            }
            WindowEvent::Resized(size) => {
                if let Err(e) = gfx.renderer.resize(size.width.max(1), size.height.max(1)) {
                    log::error!("resize failed: {e:#}");
                }
                self.needs_draw = true;
            }
            WindowEvent::RedrawRequested => {
                match draw(
                    gfx,
                    &self.cfg,
                    &self.theme,
                    &self.settings,
                    &mut self.ws,
                    &mut self.drives,
                    &mut self.icons,
                    &mut self.sidebar,
                    &mut self.preview,
                    &self.thumbs,
                    &mut self.ops_state,
                    &mut self.dir_size,
                    &mut self.paste_key,
                    &mut self.chooser,
                ) {
                    Ok(after) => self.egui_repaint_at = deadline(after),
                    Err(e) => log::error!("draw failed: {e:#}"),
                }
                self.last_draw = Instant::now();
                if std::mem::take(&mut self.ops_state.close_now) {
                    if self.session.is_some() {
                        panes::save(&self.ws, true);
                    }
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    /// Tear down every GPU object while the event loop, and with it the Wayland
    /// connection the driver's surface objects reference, is still alive.
    ///
    /// Dropping `App` after `run_app()` returns is TOO LATE. winit has shut the Wayland
    /// backend down by then, so `vkDestroySwapchainKHR` marshals on a dead `wl_proxy` and
    /// the NVIDIA driver segfaults on every single exit (coredump stack:
    /// `wl_proxy_marshal_array_flags` <- `nvidia-glcore` <- `drop_glue<vk::Renderer>` <-
    /// `drop_glue<App>` <- `main`). Hyprland then keeps the dead window mapped and shows
    /// its "not responding, Wait / Terminate" dialog.
    ///
    /// `Gfx`'s field order stays load-bearing on top of this: it drops the GPU objects
    /// before the window, and this drops the whole lot before the connection.
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // A column dragged just before closing is kept.
        colstate::save();
        tags::flush();
        dir_size::flush();
        log::debug!("exiting: releasing GPU objects before the Wayland connection closes");
        self.state = None;
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.finish_choice(event_loop) {
            return;
        }
        let Some(gfx) = &mut self.state else { return };

        // All of this happens outside input events. The Wayland on-demand-render trap means a
        // frame callback may never arrive from here, so on any change we draw DIRECTLY.
        let now = Instant::now();
        // egui's own repaint request counts as dirty, see egui_repaint_at, but only while
        // focused: unfocused, those are cosmetic (cursor blink, fades) and drawing a hidden
        // window is what exhausts the swapchain.
        let mut dirty =
            std::mem::take(&mut self.needs_draw) || (self.focused && now >= self.egui_repaint_at);

        // Live refresh: watch the folder every visible pane shows, and the folders open in it
        // in the tree, and reload the ones that changed underneath us. A folder still streaming
        // is left alone and retried later: reloading mid-stream would only restart the same scan.
        self.watch
            .sync(self.ws.panes.iter().flat_map(|p| p.tabs[p.active_tab].shown_folders()));
        for (dir, changed) in self.watch.poll() {
            self.thumbs.borrow_mut().folder_changed(&dir);
            let mut deferred = false;
            for pane in &mut self.ws.panes {
                let tab = &mut pane.tabs[pane.active_tab];
                if !tab.shown_folders().any(|f| f == dir) {
                    continue;
                }
                if tab.busy(&dir) {
                    deferred = true;
                } else {
                    log::debug!("live reload: {} ({changed:?})", dir.display());
                    tab.refresh_changed(&dir, &changed);
                    if let Some(map) = pane.map.as_ref().filter(|_| tab.path() == dir) {
                        map.refresh(&dir);
                    }
                    dirty = true;
                }
            }
            if deferred {
                self.watch.defer(dir, changed);
            }
        }
        dirty |= self.ws.poll();
        dirty |= self.drives.poll();
        // What other Explorer windows ask: the folder this one shows, or to take a tab.
        while let Some((req, asked)) = self.windows.as_ref().and_then(windows::Listener::poll) {
            match asked {
                Some(windows::Asked::Folder) => req.reply(self.ws.active_pane().tab_ref().path().to_string_lossy()),
                Some(windows::Asked::Tab { at, path }) => {
                    let to = at.and_then(|(x, y)| browser::tab_target(&gfx.egui_ctx, &self.ws, egui::pos2(x, y))).map(|(to, _)| to);
                    self.ws.receive_tab(path, to);
                    req.reply("ok");
                    dirty = true;
                }
                Some(windows::Asked::Do(order)) => {
                    let done = self.ws.carry_out(order);
                    self.sidebar.focus(false);
                    self.ops_state.preview_focused = false;
                    req.reply(done.map_or_else(|why| format!("error: {why}"), |()| "ok".into()));
                    dirty = true;
                }
                None => req.reply("error: unknown request"),
            }
        }
        // A drive to unmount: its tabs were moved last frame, and the watch on them dropped
        // just now (`watch.sync` above). Let go of the rest, then unmount.
        if let Some(mounting::Request::Unmount { device, mountpoint, name, eject }) = self.ops_state.unmount_next.take() {
            mounting::release(&mountpoint, &mut self.preview, &mut self.dir_size);
            let known = self.drives.known(&device).cloned();
            if !self.drives.start(mounting::Job::Unmount { device, mountpoint, name, eject, known }) {
                self.ops_state.toast = Some(("Another drive is still being mounted or unmounted".into(), Instant::now()));
            }
            dirty = true;
        }
        if let Some(done) = self.drives.take_done() {
            mount_done(done, &mut self.ws, &mut self.ops_state);
            dirty = true;
        }
        if self.dir_size.poll() {
            dirty = true;
        }

        if let Some((cfg, s)) = self.watcher.poll() {
            self.theme = browser::Theme::from_config(&cfg);
            self.icons.clear(); // repainted per-theme SVGs get re-read
            self.icons.set_folder_color(self.theme.folder);
            apply_font(&gfx.egui_ctx, &cfg, &mut self.font_family);
            // Menus, dialogs and fields follow a switch between a light theme and a dark one.
            vanta_ui::theme::apply_visuals(&gfx.egui_ctx, &cfg.colors);
            if docs::set_text_color(self.theme.text) {
                // Highlighted text on screen is built again in the other syntax theme.
                self.ops_state.refresh_preview = true;
            }
            self.cfg = cfg;
            // A different icon theme means everything drawn from the old one is stale.
            self.icons.set_themes(s.icon_themes.clone(), self.cfg.square);
            fileops::set_keep_dates(s.keep_dates);
            if self.chooser.is_none() {
                trash_age::set(s.trash_max_age);
            }
            if office::set_number_locale(&s.number_locale) {
                // A sheet on screen is read again with the new separators.
                self.ops_state.refresh_preview = true;
            }
            columns::update_fill(s.folder_sizes, &s.columns);
            if model::set_folders_first(s.folders_first) {
                for tab in self.ws.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()) {
                    tab.listing.apply_sort();
                }
            }
            self.settings = s;
            dirty = true;
        }

        gfx.hdr
            .set_output(gfx.window.current_monitor().and_then(|m| m.name()));
        if let Some(mc) = gfx.hdr.poll() {
            log::info!(
                "monitor colour state -> hdr={} sdrBrightness={:.2} sdrSaturation={:.2} ref={:.0}nits",
                mc.hdr, mc.sdr_brightness, mc.sdr_saturation, mc.sdr_max_luminance
            );
            if let Err(e) = gfx.renderer.set_hdr(mc.hdr) {
                log::error!("HDR mode switch failed: {e:#}");
            }
            dirty = true;
        }

        dirty |= self.sidebar.poll();

        while let Ok(ev) = self.ops_state.ops.rx.try_recv() {
            dirty = true;
            match ev {
                fileops::Event::Queued { id, kind, items } => {
                    self.ops_state.active.push(OpUi::new(id, kind, items));
                }
                fileops::Event::Started {
                    id,
                    kind,
                    total_bytes,
                    total_items,
                } => {
                    if !self.ops_state.active.iter().any(|o| o.id == id) {
                        self.ops_state.active.push(OpUi::new(id, kind, total_items));
                    }
                    if let Some(op) = self.ops_state.active.iter_mut().find(|o| o.id == id) {
                        op.queued = false;
                        op.kind = kind;
                        op.total_bytes = total_bytes;
                        op.total_items = total_items;
                        op.last = Some((std::time::Instant::now(), 0));
                    }
                }
                fileops::Event::Progress {
                    id,
                    bytes_done,
                    items_done,
                    current,
                } => {
                    if let Some(op) = self.ops_state.active.iter_mut().find(|o| o.id == id) {
                        op.progress(bytes_done, std::time::Instant::now());
                        op.items_done = items_done;
                        op.current = current;
                    }
                }
                fileops::Event::Conflict { id, name, folders, more, reply } => {
                    self.ops_state.pending_conflict = Some((id, name, folders, more, reply));
                }
                fileops::Event::Error { id, name, error, reply } => {
                    self.ops_state.pending_error = Some((id, name, error, reply));
                }
                fileops::Event::Done {
                    id,
                    affected,
                    undo,
                    warning,
                } => {
                    // What was left out stays on screen until dismissed: a toast is gone before
                    // anyone reads a list of files.
                    let notice = warning.and_then(|w| {
                        let op = self.ops_state.active.iter_mut().find(|o| o.id == id)?;
                        op.error = Some(w);
                        op.finished = true;
                        Some(())
                    });
                    if let Some(rec) = undo {
                        match self.ops_state.reversing.remove(&id) {
                            Some(Reversal::Undo) => self.ops_state.redo.push(rec),
                            Some(Reversal::Redo) => self.ops_state.undo.push(rec),
                            None => {
                                // A fresh user action invalidates any redo future.
                                self.ops_state.undo.push(rec);
                                self.ops_state.redo.clear();
                            }
                        }
                    } else {
                        self.ops_state.reversing.remove(&id);
                    }
                    if notice.is_none() {
                        self.ops_state.active.retain(|o| o.id != id);
                    }
                    self.ops_state.ops.forget(id);
                    affected.iter().for_each(|d| self.thumbs.borrow_mut().folder_changed(d));
                    reload_affected(&mut self.ws, &affected);
                }
                fileops::Event::Failed {
                    id,
                    error,
                    affected,
                } => {
                    self.ops_state.reversing.remove(&id);
                    let folder = self.ops_state.ops.folder_of(id);
                    if let Some(op) = self.ops_state.active.iter_mut().find(|o| o.id == id) {
                        op.error = Some(error);
                        op.folder = folder.or_else(|| affected.last().cloned());
                    }
                    self.ops_state.ops.forget(id);
                    affected.iter().for_each(|d| self.thumbs.borrow_mut().folder_changed(d));
                    reload_affected(&mut self.ws, &affected);
                }
            }
        }
        dirty |= admin_tick(&mut self.ws, &mut self.ops_state, &gfx.egui_ctx);
        if let Some(line) = actions::take_done().pop() {
            self.ops_state.toast = Some((line, std::time::Instant::now()));
            dirty = true;
        }
        let mut dnd_waiting = false;
        if let Some(d) = &mut gfx.dnd {
            d.set_accepting(self.chooser.is_none());
            dirty |= d.poll();
            dnd_waiting = d.waiting();
        }
        dirty |= self.thumbs.borrow_mut().poll(&gfx.egui_ctx);
        dirty |= probe::poll();

        self.ops_state.views.tick();
        colstate::tick();
        let dark_raster = self.settings.dark_pages.applies(true, self.theme.is_dark()) && !self.preview.show_original.get();
        self.preview.set_dark_raster(dark_raster);
        if let Some((img, keep_prev)) = self.preview.poll(&gfx.egui_ctx) {
            match gfx.renderer.upload_hdr(img.w, img.h, &img.rgba16f, keep_prev) {
                Ok(()) => log::debug!(
                    "preview uploaded {}x{} kind={:?} primaries={:?}",
                    img.w,
                    img.h,
                    img.kind,
                    img.primaries
                ),
                Err(e) => log::error!("preview upload failed: {e:#}"),
            }
            dirty = true;
        }
        // Independent of the config reload on purpose, see IconCache::poll_theme.
        dirty |= self.icons.poll_theme();
        dirty |= self.icons.poll_folders();

        // Software frame cap. With FIFO, the blocking acquire accidentally paced input-driven
        // redraws to the refresh rate; MAILBOX (which fixed the idle->input freeze, see
        // vk.rs) removes that back-pressure, and a cursor sweep then redraws at event rate,
        // measured at about 500 fps. Cap at ~166 fps: below the display period, so the compositor
        // samples the same frames it would have anyway and no latency is added, but the
        // event-rate spin is gone. Deferring re-arms needs_draw so every dirty source polled
        // above still lands in the deferred frame, and pulls egui_repaint_at forward so the
        // sleep scheduling below wakes us in time, a plain skip would hit the Wayland
        // on-demand-render trap and might never draw.
        const MIN_FRAME: Duration = Duration::from_millis(6);
        if dirty && self.last_draw.elapsed() < MIN_FRAME {
            self.needs_draw = true;
            dirty = false;
            self.egui_repaint_at = self.egui_repaint_at.min(self.last_draw + MIN_FRAME);
        }

        if dirty {
            self.last_draw = Instant::now();
            let started = Instant::now();
            let mut requested = Duration::MAX;
            match draw(
                gfx,
                &self.cfg,
                &self.theme,
                &self.settings,
                &mut self.ws,
                &mut self.drives,
                &mut self.icons,
                &mut self.sidebar,
                &mut self.preview,
                &self.thumbs,
                &mut self.ops_state,
                &mut self.dir_size,
                &mut self.paste_key,
                &mut self.chooser,
            ) {
                Ok(after) => {
                    requested = after;
                    self.egui_repaint_at = deadline(after);
                }
                Err(e) => log::error!("draw failed: {e:#}"),
            }
            // AFTER the draw, which is when the UI has actually made its thumbnail requests.
            // It used to run before, which contradicted end_frame's own contract and became a
            // real fault once queued-but-no-longer-visible work started being dropped: on an
            // iteration with no draw, the visible set read as EMPTY, so every pending
            // thumbnail looked scrolled-away and was discarded along with its slot. The next
            // draw re-requested them, the next idle tick threw them away again, and grid
            // thumbnails never got dispatched at all.
            self.thumbs.borrow_mut().end_frame(&gfx.egui_ctx);
            probe::end_frame();
            if self.latency_probe {
                let queued = std::mem::take(&mut self.events_since_draw);
                let since_input = self
                    .input_at
                    .take()
                    .map(|t| t.elapsed().as_secs_f32() * 1000.0)
                    .unwrap_or(f32::NAN);
                log::debug!(
                    "frame: draw {:.1} ms | input->present {:.1} ms | {queued} events queued | egui next in {:?}",
                    started.elapsed().as_secs_f32() * 1000.0,
                    since_input,
                    requested
                );
            } else {
                self.events_since_draw = 0;
                self.input_at = None;
            }
        }

        // The window keeping the session closed: the next one to try takes it, and from now on
        // its own tabs and panes are what the next start opens, so the window closed last is
        // the one remembered. Every few seconds: a flock that fails costs next to nothing.
        if let Some(tried) = self.session_heir {
            if tried.elapsed() >= Duration::from_secs(3) {
                self.session_heir = Some(Instant::now());
                if let Some(lock) = panes::lock_session() {
                    log::info!("session: the window keeping it closed; this one keeps it now");
                    self.session = Some(lock);
                    self.session_heir = None;
                    self.last_session_save = Instant::now();
                    panes::save(&self.ws, false);
                }
            }
        }

        if self.session.is_some() && self.last_session_save.elapsed() >= Duration::from_secs(30) {
            self.last_session_save = Instant::now();
            panes::save(&self.ws, false);
        }

        // Sleep until whichever comes first: egui's next frame, or the poll floor that keeps
        // the config/HDR/drive channels drained. The 1 ms lower bound is a hard guarantee that
        // we never busy-spin, no matter what egui asks for.
        let streaming = self
            .ws
            .panes
            .iter()
            .any(|p| p.tabs.iter().any(|t| t.rx.is_some()));
        let floor = if streaming || dnd_waiting {
            Duration::from_millis(8)
        } else {
            Duration::from_millis(100)
        };
        let now = Instant::now();
        // Unfocused, egui's repaint time is ignored for drawing (above), so it must not set the
        // sleep either: a past request would otherwise wake the loop every millisecond, draw
        // nothing, and do it again until focus comes back.
        let until_egui = if self.focused { self.egui_repaint_at.saturating_duration_since(now) } else { floor };
        let delay = until_egui.min(floor).max(Duration::from_millis(1));
        event_loop.set_control_flow(ControlFlow::WaitUntil(now + delay));
    }
}

impl App {
    /// Once the chooser has its answer: remember where it was made and how the window was left,
    /// write the answer out, and leave. True when the loop is ending.
    fn finish_choice(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let Some(outcome) = self.chooser.as_ref().and_then(|c| c.outcome.clone()) else { return false };
        let filter = self.chooser.as_ref().and_then(|c| c.filter);
        let app = self.chooser.as_ref().map(|c| c.request.app.clone()).unwrap_or_default();
        let prefs = &mut self.chooser_prefs;
        if let Some(gfx) = &self.state {
            let size = gfx.window.inner_size().to_logical::<f32>(gfx.window.scale_factor());
            (prefs.width, prefs.height) = (size.width.max(480.0), size.height.max(320.0));
        }
        prefs.preview_open = self.ws.preview_open;
        prefs.preview_w = self.ws.preview_w;
        prefs.sidebar_width = self.ws.sidebar_width;
        let pane = self.ws.active_pane();
        (prefs.zoom, prefs.tree, prefs.show_hidden) = (pane.zoom, pane.tree, pane.show_hidden);
        match outcome {
            chooser::Outcome::Chosen(paths) => {
                prefs.remember(&app, pane.tab_ref().path());
                println!("{}", chooser::answer(&paths, filter));
                self.exit_code = 0;
            }
            chooser::Outcome::Cancelled => self.exit_code = 1,
        }
        self.chooser_prefs.save();
        event_loop.exit();
        true
    }

    fn init(&mut self, event_loop: &ActiveEventLoop) -> Result<Gfx> {
        // No titlebar, no min/max/close under Hyprland, which draws the border and owns window
        // management. Elsewhere the compositor's decorations are asked for, so the window can
        // still be moved and closed.
        // The chooser is its own kind of window, so a compositor rule can float it, with the
        // title the asking program gave and the size it was last left at.
        let (title, app_id, size) = match &self.chooser {
            Some(c) => (
                if c.request.title.is_empty() { "Choose a file".to_string() } else { c.request.title.clone() },
                "vantaexplorer-chooser",
                (self.chooser_prefs.width, self.chooser_prefs.height),
            ),
            None => ("Vanta Explorer".to_string(), "vantaexplorer", (1280.0, 800.0)),
        };
        let attrs = Window::default_attributes()
            .with_title(title)
            .with_decorations(std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none())
            // Transparent matters even though we composite our own alpha: without it winit
            // marks the whole wl_surface as an OPAQUE REGION, and Hyprland then skips the
            // blur pass behind the window while still alpha-blending the buffer, the
            // background reads see-through but razor sharp instead of frosted like every
            // other translucent window (kitty, Dolphin/Kvantum).
            .with_transparent(true)
            .with_inner_size(winit::dpi::LogicalSize::new(size.0, size.1));
        #[cfg(target_os = "linux")]
        let attrs = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attrs.with_name(app_id, app_id)
        };
        let window = Arc::new(event_loop.create_window(attrs).context("create window")?);
        let (display_ptr, surface_ptr) = wayland_handles(&window)?;

        let mut hdr = hdrmon::HdrMonitor::new();
        let output = window.current_monitor().and_then(|m| m.name());
        hdr.set_output(output.clone());
        let want_hdr = hdr.query_now(output.as_deref()).hdr;

        let size = window.inner_size();
        let renderer = unsafe {
            vk::Renderer::new(
                display_ptr,
                surface_ptr,
                size.width.max(1),
                size.height.max(1),
                want_hdr,
            )?
        };

        if self.probe {
            let _ = renderer.report_formats();
            return Err(anyhow!("__probe_done__"));
        }

        // Best-effort: no drag and drop is a missing feature, not a reason to fail startup.
        // Made BEFORE egui-winit's state: Hyprland gives drags and the clipboard to the first
        // data device a program makes, and egui-winit may make one of its own (see vanta_wl::dnd).
        let dnd = match wayland_handles(&window).and_then(|(d, s)| dnd::Dnd::new(d, s)) {
            Ok(d) => Some(d),
            Err(e) => {
                log::warn!("drag and drop unavailable: {e:#}");
                None
            }
        };

        let egui_ctx = egui::Context::default();
        // Ctrl+plus/minus/0 zoom the icons (browser.rs), not the whole interface.
        egui_ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
            // Half a second, as in Windows: egui's 0.3 s read a slower double-click as two
            // clicks, and the second one renamed the file instead of opening it.
            o.input_options.max_double_click_delay = browser::DOUBLE_CLICK.as_secs_f64();
        });
        let egui_winit = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &*window,
            None,
            None,
            None,
        );

        let egui_renderer = egui_ash_renderer::Renderer::with_default_allocator(
            renderer.instance_ref(),
            renderer.physical_device,
            renderer.device.clone(),
            RenderMode::RenderPass(renderer.ui_pass),
            Options {
                in_flight_frames: vk::FRAMES_IN_FLIGHT,
                // true = egui emits LINEAR values into our fp16 UI layer; the composite
                // shader then only applies ui_scale.
                srgb_framebuffer: true,
                ..Default::default()
            },
        )
        .map_err(|e| anyhow!("egui renderer: {e}"))?;

        // The chooser belongs to the window that asked for it, when the portal named one.
        if let Some(c) = self.chooser.as_ref().filter(|c| !c.request.parent.is_empty()) {
            if let Err(e) = wayland_handles(&window).and_then(|(d, s)| chooser::adopt(d, s, &c.request.parent)) {
                log::info!("the chooser stands alone: {e:#}");
            }
        }

        Ok(Gfx {
            window,
            renderer,
            egui_ctx,
            egui_winit,
            egui_renderer,
            hdr,
            dnd,
            incoming_drag: false,
            incoming_payload: false,
            drop_cleanup: false,
            restore_modifiers: None,
            pending_paste: None,
            release_after_drag: None,
        })
    }
}

/// A drag from another window over ours, handed to egui as if it were a drag between panes:
/// its paths as the drag payload, the pointer where the drag is, and on the drop a release
/// there. Folders light up under it, the "Move/Copy" note follows it, Ctrl copies, and the drop
/// lands in the same code. While the compositor runs a drag, winit sees no pointer events of
/// its own, so these are the only ones egui gets.
/// C, X or V, by the letter typed or, on a keyboard without them, by the key's place, as
/// egui-winit tells them.
fn clipboard_letter(key: &winit::event::KeyEvent) -> Option<egui::Key> {
    use winit::keyboard::{KeyCode, PhysicalKey};
    if let winit::keyboard::Key::Character(c) = &key.logical_key {
        match c.to_lowercase().as_str() {
            "c" => return Some(egui::Key::C),
            "x" => return Some(egui::Key::X),
            "v" => return Some(egui::Key::V),
            _ => {}
        }
    }
    match key.physical_key {
        PhysicalKey::Code(KeyCode::KeyC) => Some(egui::Key::C),
        PhysicalKey::Code(KeyCode::KeyX) => Some(egui::Key::X),
        PhysicalKey::Code(KeyCode::KeyV) => Some(egui::Key::V),
        _ => None,
    }
}

fn feed_incoming_drag(gfx: &mut Gfx, raw: &mut egui::RawInput) {
    let Some(d) = &mut gfx.dnd else { return };
    let id = egui::Id::new("dnd");
    // Surface-local logical pixels to egui points.
    let scale = gfx.window.scale_factor() as f32 / gfx.egui_ctx.pixels_per_point();
    let point = |(x, y): (f64, f64)| egui::pos2(x as f32 * scale, y as f32 * scale);

    if let Some(button) = gfx.release_after_drag.take() {
        let away = egui::pos2(-1.0, -1.0);
        let modifiers = gfx.egui_ctx.input(|i| i.modifiers);
        raw.events.push(egui::Event::PointerMoved(away));
        raw.events.push(egui::Event::PointerButton { pos: away, button, pressed: false, modifiers });
        raw.events.push(egui::Event::PointerGone);
    }

    if std::mem::take(&mut gfx.drop_cleanup) {
        gfx.egui_ctx.memory_mut(|m| m.data.remove_temp::<browser::DragPayload>(id));
        raw.events.push(egui::Event::PointerGone);
        if let Some(m) = gfx.restore_modifiers.take() {
            raw.events.push(egui::Event::ModifiersChanged(m));
        }
    }

    if let Some(drop) = d.take_drop() {
        gfx.incoming_drag = false;
        gfx.incoming_payload = false;
        gfx.drop_cleanup = true;
        if drop.paths.is_empty() {
            return;
        }
        let pos = point(drop.pos);
        gfx.egui_ctx.memory_mut(|m| m.data.insert_temp(id, browser::DragPayload { source_paths: drop.paths, secondary: drop.ask }));
        // A source that allows no move gets a copy, as Ctrl would ask for.
        let mut modifiers = gfx.egui_ctx.input(|i| i.modifiers);
        if drop.copy_only && !modifiers.ctrl {
            gfx.restore_modifiers = Some(modifiers);
            modifiers.ctrl = true;
            modifiers.command = true;
            raw.events.push(egui::Event::ModifiersChanged(modifiers));
        }
        raw.events.push(egui::Event::PointerMoved(pos));
        raw.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers });
        return;
    }

    if let Some(over) = d.incoming() {
        gfx.incoming_drag = true;
        raw.events.push(egui::Event::PointerMoved(point(over.pos)));
        let has_payload = gfx.egui_ctx.memory(|m| m.data.get_temp::<browser::DragPayload>(id).is_some());
        if let Some(paths) = over.paths.filter(|p| !p.is_empty() && !has_payload) {
            gfx.egui_ctx.memory_mut(|m| m.data.insert_temp(id, browser::DragPayload { source_paths: paths, secondary: over.ask }));
            gfx.incoming_payload = true;
        }
    } else if std::mem::take(&mut gfx.incoming_drag) {
        // It left without dropping.
        if std::mem::take(&mut gfx.incoming_payload) {
            gfx.egui_ctx.memory_mut(|m| m.data.remove_temp::<browser::DragPayload>(id));
        }
        raw.events.push(egui::Event::PointerGone);
    }
}

/// Resolve the theme font and hand it to egui. Re-applied on config reload.
///
/// Besides the text font there is a bold family for documents (`office::view::BOLD`): the
/// theme font's bold cut, or the text font again when it has none. It is always registered,
/// also when the theme font is missing, because egui panics on a family it was never given.
fn apply_font(ctx: &egui::Context, cfg: &config::Config, current: &mut Option<String>) {
    if current.as_deref() == Some(cfg.font.family.as_str()) {
        return;
    }
    let mut fonts = egui::FontDefinitions::default();
    // The installed font, or the built-in Poppins when that is the family and it is missing.
    match vanta_ui::font::file_bytes(&cfg.font.family) {
        Some(bytes) => {
            fonts.font_data.insert("theme".into(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "theme".into());
            log::info!("font: {}", cfg.font.family);
        }
        None => log::warn!("font {} not found; keeping the built-in one", cfg.font.family),
    }
    let mut bold = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    // Fontconfig's weight 200 is bold.
    if let Some(bytes) = vanta_ui::font::file_bytes(&format!("{}:weight=200", cfg.font.family)) {
        fonts.font_data.insert("theme-bold".into(), Arc::new(egui::FontData::from_owned(bytes)));
        bold.insert(0, "theme-bold".into());
    }
    fonts.families.insert(egui::FontFamily::Name(office::view::BOLD.into()), bold);
    ctx.set_fonts(fonts);
    *current = Some(cfg.font.family.clone());
}

/// Returns how long egui wants before the next frame.
#[allow(clippy::too_many_arguments)]
fn draw(
    gfx: &mut Gfx,
    cfg: &config::Config,
    theme: &browser::Theme,
    settings: &settings::Settings,
    ws: &mut panes::Workspace,
    drives: &mut drives::Drives,
    icons: &mut icons::IconCache,
    sidebar: &mut sidebar::Sidebar,
    preview: &mut preview::Preview,
    thumbs: &std::cell::RefCell<thumbs::Thumbs>,
    app_ops: &mut OpsState,
    dir_size: &mut crate::dir_size::DirSize,
    paste_key: &mut bool,
    chooser: &mut Option<chooser::State>,
) -> Result<Duration> {
    let mut raw_input = gfx.egui_winit.take_egui_input(&gfx.window);
    feed_incoming_drag(gfx, &mut raw_input);
    // Keys of one's own, before anything reads the keys, and before the palette's own pressing
    // and letting go is put in, which must reach egui as it is.
    keys::update(&settings.keys);
    if let Some(label) = keys::translate(&mut raw_input.events) {
        app_ops.palette = Some(palette::Palette::run(label));
        gfx.egui_ctx.request_repaint();
    }
    if let Some(r) = app_ops.palette_release.take() {
        palette::release(r, &mut raw_input);
    }
    // A question up: its Tab is taken here, before egui moves its focus with it.
    let asking = app_ops.pending_delete.is_some()
        || app_ops.pending_conflict.is_some()
        || app_ops.pending_error.is_some()
        || app_ops.editor_prompt.is_some()
        || app_ops.mount_dialog.is_some()
        || chooser.as_ref().is_some_and(|c| c.replace.is_some());
    let mut dialog_tab = None;
    if asking {
        raw_input.events.retain(|e| match e {
            egui::Event::Key { key: egui::Key::Tab, pressed, modifiers, .. } => {
                if *pressed {
                    dialog_tab = Some(modifiers.shift);
                }
                false
            }
            _ => true,
        });
    }
    gfx.egui_ctx.data_mut(|d| match dialog_tab {
        Some(shift) => {
            d.insert_temp(egui::Id::new(browser::DIALOG_TAB), shift);
        }
        None => d.remove::<bool>(egui::Id::new(browser::DIALOG_TAB)),
    });
    if let Some(fire) = app_ops.palette_fire.take() {
        app_ops.palette_release = palette::press(fire, &mut raw_input, &gfx.egui_ctx);
        if app_ops.palette_release.is_some() {
            gfx.egui_ctx.request_repaint();
        }
    }
    if let Some(text) = gfx.pending_paste.take() {
        raw_input.events.push(egui::Event::Paste(text));
    }
    let hdr_sc = gfx.renderer.hdr_active;
    let hdr_mon = gfx.hdr.is_hdr();

    let hdr_out = hdr_sc && hdr_mon;
    let mc = gfx.hdr.color();
    let (ui_scale, ui_sat) = if !hdr_out {
        (1.0, 1.0)
    } else if cfg.ui.match_desktop {
        (mc.desktop_ui_scale(), mc.sdr_saturation)
    } else {
        (cfg.ui_scale_hdr(), cfg.ui.saturation)
    };

    // The UI reports where the preview image goes and which file it wants; both are read
    // back after the pass so the HDR layer can draw underneath it next. File operations
    // likewise queue as actions and execute here, after all borrows are released.
    // The preview's mark says "SDR (tone mapped)" for an HDR picture on an SDR screen.
    gfx.egui_ctx.data_mut(|d| d.insert_temp(egui::Id::new(browser::HDR_SCREEN), hdr_out));
    let hdr_rect = std::cell::Cell::new(browser::HdrPlaces::default());
    let want_preview = std::cell::Cell::new(None);
    let actions = std::cell::RefCell::new(Vec::new());
    // Files on the system clipboard, from any window or file manager; our own state only when
    // there is no Wayland clipboard to use.
    let clipboard_filled = match gfx.dnd.as_mut() {
        Some(d) => d.clipboard_has_files(),
        None => app_ops.clipboard.is_some(),
    };
    app_ops.pastable = if clipboard_filled { None } else { gfx.dnd.as_mut().and_then(|d| d.clipboard_kind()) };
    // Properties compares a worked-out SHA-256 with one copied, read once when it is done.
    if let Some(p) = app_ops.properties.as_mut().filter(|p| p.wants_clipboard()) {
        p.set_clipboard(gfx.dnd.as_mut().and_then(|d| d.clipboard()));
    }
    // Files put on the clipboard this frame: their paths go with them as text, so the "copy
    // the paths" text the browser asks for alongside must not replace them.
    let mut files_on_clipboard = false;
    // Cut files are drawn faded, in every window, until they are pasted.
    let cut_paths: std::collections::HashSet<std::path::PathBuf> = match gfx.dnd.as_mut() {
        Some(d) => d.cut_files().into_iter().collect(),
        None => app_ops.clipboard.iter().filter(|c| c.1).flat_map(|c| c.0.clone()).collect(),
    };
    paper::refresh(|| gfx.window.available_monitors().filter_map(|m| m.name()).collect());
    let mut output = gfx.egui_ctx.run_ui(raw_input, |root| {
        app_ui(
            root,
            theme,
            settings,
            ws,
            drives,
            icons,
            sidebar,
            preview,
            thumbs,
            &actions,
            clipboard_filled,
            &cut_paths,
            app_ops,
            dir_size,
            &hdr_rect,
            &want_preview,
            paste_key,
            chooser,
        );
        // After everything this frame has opened: menus and the palette grow in where they open.
        browser::grow_popups(root.ctx(), settings.animations);
    });
    // Keys of one's own work in the next frame unless a dialog, the palette or a text field has
    // the keys, and not in the file chooser, which keeps only some of the commands.
    keys::set_live(
        chooser.is_none()
            && app_ops.palette.is_none()
            && !gfx.egui_ctx.text_edit_focused()
            && !help::is_open(&gfx.egui_ctx)
            && !settings_ui::is_open(&gfx.egui_ctx)
            && app_ops.pending_delete.is_none()
            && app_ops.pending_conflict.is_none()
            && app_ops.pending_error.is_none()
            && app_ops.open_with.is_none()
            && app_ops.properties.is_none()
            && app_ops.batch_rename.is_none()
            && app_ops.editor_prompt.is_none()
            && app_ops.mount_dialog.is_none(),
    );

    for action in actions.into_inner() {
        match action {
            browser::Action::Submit(req) => {
                app_ops.ops.submit(req);
            }
            browser::Action::ConfirmDelete(paths) => {
                // Starts on Cancel: the destructive button should never be one blind Enter away.
                app_ops.pending_delete = Some((Confirm::Delete(paths), false));
            }
            browser::Action::Toast(msg) => {
                app_ops.toast = Some((msg, std::time::Instant::now()));
            }
            browser::Action::OpenAdmin(folder) => {
                app_ops.admin_wanted = Some(folder);
            }
            browser::Action::EmptyTrash => {
                app_ops.pending_delete = Some((Confirm::EmptyTrash, false));
            }
            browser::Action::OpenInNewTab(folder) => {
                if chooser.is_none() {
                    ws.active_pane().open_tab(folder);
                }
            }
            browser::Action::ToggleGroups => {
                let pane = ws.active_pane();
                pane.groups = !pane.groups;
            }
            browser::Action::DiskMap(folder) => {
                let pane = ws.active_pane();
                pane.tab().navigate(folder);
                pane.map.get_or_insert_with(diskmap::Map::new);
            }
            browser::Action::Restore(paths) => {
                let items = fileops::trash_items_at(&paths);
                if items.is_empty() {
                    app_ops.toast = Some((
                        "Nothing to restore: no trash record for the selection".into(),
                        std::time::Instant::now(),
                    ));
                } else {
                    app_ops.ops.submit(fileops::Request {
                        kind: fileops::OpKind::RestoreTrash,
                        trash_items: items,
                        ..Default::default()
                    });
                }
            }
            browser::Action::SetClipboard { paths, cut } => {
                // From an archive: its members unpacked, and copied, never cut (an archive is
                // not changed from here).
                let in_archive = paths.iter().any(|p| archive::split(p).is_some());
                let (paths, failed) = if in_archive { archive::materialize(&paths) } else { (paths, None) };
                if let Some(why) = failed {
                    app_ops.toast = Some((format!("Could not unpack: {why}"), std::time::Instant::now()));
                }
                let cut = cut && !in_archive;
                if let Some(d) = &mut gfx.dnd {
                    d.set_clipboard_files(&paths, cut);
                    files_on_clipboard = true;
                }
                app_ops.clipboard = Some((paths, cut));
            }
            browser::Action::Paste { dest } => {
                // The system clipboard, so files copied in another window (or in Nautilus or
                // Dolphin) paste here too.
                let files = match gfx.dnd.as_mut() {
                    Some(d) => d.clipboard_files(),
                    None => app_ops.clipboard.clone(),
                };
                if files.is_none() && app_ops.pastable.is_some() {
                    paste_as_file(gfx, ws, app_ops, &dest);
                } else if let Some((paths, cut)) = files {
                    app_ops.ops.submit(fileops::Request::new(if cut {
                            fileops::OpKind::Move
                        } else {
                            fileops::OpKind::Copy
                        }, paths, Some(dest)));
                    if cut {
                        // A cut pastes once.
                        app_ops.clipboard = None;
                        if let Some(d) = &mut gfx.dnd {
                            d.clear_clipboard();
                        }
                    }
                }
            }
            browser::Action::PasteLink { dest } => {
                let files = match gfx.dnd.as_mut() {
                    Some(d) => d.clipboard_files(),
                    None => app_ops.clipboard.clone(),
                };
                // A cut stays on the clipboard: a link takes nothing away from where it points.
                if let Some((paths, _)) = files {
                    match link_refusal(&paths, &dest) {
                        Some(why) => app_ops.toast = Some((why.to_string(), std::time::Instant::now())),
                        None => {
                            app_ops.ops.submit(fileops::Request::new(fileops::OpKind::Link, paths, Some(dest)));
                        }
                    }
                }
            }
            browser::Action::OpenDropMenu { sources, dest } => {
                if let Some(pos) = gfx.egui_ctx.pointer_interact_pos() {
                    app_ops.drop_menu = Some((sources, dest, pos));
                }
            }
            // Dropped on the trash: trashed, with the record that lets it be restored. Moving
            // it into the trash's folder would leave it there with no way back.
            browser::Action::Drop { sources, dest, .. } if fileops::in_trash(&dest) => {
                if !sources.iter().any(|s| s.starts_with(fileops::trash_files_dir())) {
                    app_ops.ops.submit(fileops::Request::new(fileops::OpKind::Trash, sources, None));
                }
            }
            browser::Action::Drop { sources, dest, copy } => {
                app_ops.ops.submit(fileops::Request::new(
                    if copy { fileops::OpKind::Copy } else { fileops::OpKind::Move },
                    sources,
                    Some(dest),
                ));
            }
            browser::Action::Properties(paths) => {
                app_ops.properties = Some(props::Properties::new(paths, &settings.date_format));
            }
            browser::Action::Tags(paths) => {
                app_ops.tags = Some(tags::Window::new(paths));
            }
            browser::Action::MountImage(path) => {
                // Without udisks to mount it, what can be read as an archive still is.
                if !drives.service() {
                    open_unmounted(&path, ws, app_ops, "udisks is not running");
                } else if app_ops.unmount_next.is_some() || !drives.start(mounting::Job::Image(path.clone())) {
                    app_ops.toast = Some(("Another drive is still being mounted or unmounted".into(), std::time::Instant::now()));
                } else {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    app_ops.toast = Some((format!("Mounting {name}..."), std::time::Instant::now()));
                }
            }
            browser::Action::View(paths) => {
                if let Err(why) = paper::view(&paths) {
                    app_ops.toast = Some((why, std::time::Instant::now()));
                }
            }
            browser::Action::Wallpaper(path) => {
                let ctx = gfx.egui_ctx.clone();
                paper::put_up(path, move || ctx.request_repaint());
            }
            browser::Action::Convert(paths) => app_ops.convert = Some(convert::Window::new(paths)),
            browser::Action::SaveSearch => {
                let search = sidebar::SavedSearch::of(ws.active_pane().tab_ref());
                let (query, new) = (search.query.clone(), sidebar.save_search(search));
                app_ops.toast = Some((if new { format!("Search for {query} saved in the sidebar") } else { "That search is saved already".into() }, std::time::Instant::now()));
            }
            browser::Action::BatchRename(entries) => {
                app_ops.batch_rename = Some(batchrename::State::new(entries));
            }
            browser::Action::OpenWith(paths) => {
                app_ops.open_with = Some(open_with_state(paths));
            }
            browser::Action::RecordRename { from, to } => {
                app_ops.undo.push(fileops::UndoRecord {
                    action: fileops::UndoAction::Renamed { from, to },
                    displaced: Vec::new(),
                    emptied: Vec::new(),
                });
                app_ops.redo.clear();
            }
            browser::Action::TogglePreview => ws.preview_open = !ws.preview_open,
            browser::Action::Activate(paths) => match chooser {
                Some(c) => c.activated(paths),
                None => {
                    // What is in an archive is unpacked first, and the unpacked file opened.
                    let (paths, failed) = archive::materialize(&paths);
                    if let Some(why) = failed {
                        app_ops.toast = Some((format!("Could not unpack: {why}"), std::time::Instant::now()));
                    }
                    for p in &paths {
                        recent::log(p);
                        let _ = std::process::Command::new("xdg-open").arg(p).spawn();
                    }
                }
            },
            browser::Action::RecordCreated(path) => {
                // Same shape as a copy: undoing it puts the new entry in the trash.
                app_ops.undo.push(fileops::UndoRecord {
                    action: fileops::UndoAction::Copied(vec![path]),
                    displaced: Vec::new(),
                    emptied: Vec::new(),
                });
                app_ops.redo.clear();
            }
            browser::Action::AddToSidebar { index, path } => sidebar.add(index, &path),
            browser::Action::Custom(name, commands) => {
                let ctx = gfx.egui_ctx.clone();
                app_ops.toast = Some((format!("{name}..."), std::time::Instant::now()));
                actions::run(name, commands, move || ctx.request_repaint());
            }
            browser::Action::OpenTerminal(dir) => {
                let dir_s = dir.to_string_lossy().into_owned();
                let Some((terminal, args)) = settings.terminal_command() else {
                    let msg = "No terminal found; set \"terminal\" in explorer.local.jsonc".to_string();
                    log::error!("{msg}");
                    app_ops.toast = Some((msg, std::time::Instant::now()));
                    continue;
                };
                let args: Vec<String> = args.iter().map(|a| a.replace("{dir}", &dir_s)).collect();
                // current_dir as well as the flag: a terminal configured with no arguments
                // at all still lands in the right folder.
                match std::process::Command::new(&terminal)
                    .args(&args)
                    .current_dir(&dir)
                    .spawn()
                {
                    Ok(_) => {}
                    Err(e) => {
                        let msg = format!("Could not start {terminal}: {e}");
                        log::error!("{msg}");
                        app_ops.toast = Some((msg, std::time::Instant::now()));
                    }
                }
            }
            browser::Action::CloseWindow => {
                if chooser.is_none() {
                    app_ops.close_now = true;
                }
            }
            browser::Action::NewWindow(folder) => {
                // A window of its own on the folder, as `vantaexplorer <folder>` opens one.
                let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg(&folder).spawn());
                match started {
                    // Waited for on the side, so it does not linger as a zombie once closed.
                    Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
                    Err(e) => {
                        let msg = format!("Could not open a new window: {e}");
                        log::error!("{msg}");
                        app_ops.toast = Some((msg, std::time::Instant::now()));
                    }
                }
            }
            browser::Action::CalculateDirSize(path) => {
                dir_size.start(path);
            }
        }
    }

    if std::mem::take(&mut app_ops.refresh_preview) {
        preview.clear();
    }
    match want_preview.take() {
        Some((path, page)) => preview.request(&path, page, &gfx.egui_ctx),
        None => {
            preview.clear();
            // Free the texture when the preview goes away, but only once, the guard keeps
            // the device_wait_idle inside clear_hdr off the per-frame path.
            if gfx.renderer.has_hdr_texture() {
                gfx.renderer.clear_hdr();
            }
        }
    }

    // egui works in points; the swapchain is physical pixels.
    let s = output.pixels_per_point;
    let to_draw = |p: browser::HdrPlace| vk::HdrDraw {
        x: p.rect.min.x * s,
        y: p.rect.min.y * s,
        w: p.rect.width() * s,
        h: p.rect.height() * s,
        primaries: preview::primaries_index(p.primaries),
        exposure: 1.0,
        opacity: p.opacity,
        hdr: p.hdr,
        as_sdr: p.as_sdr,
    };
    let places = hdr_rect.get();
    let hdr_draw = places.current.map(to_draw);
    let prev_draw = places.prev.map(to_draw);
    // The file shown before goes once this one has faded in all the way.
    if preview.held.is_some() && gfx.egui_ctx.data(|d| d.get_temp::<bool>(egui::Id::new(browser::PREVIEW_SETTLED))).unwrap_or(false) {
        preview.held = None;
    }
    if preview.held.as_ref().is_none_or(|h| !h.in_prev_slot) && gfx.renderer.has_prev_texture() {
        gfx.renderer.clear_prev();
    }

    let repaint_after = output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map(|v| v.repaint_delay)
        .unwrap_or(Duration::MAX);

    // Copied text goes on the system clipboard through our own data device (see vanta_wl::dnd).
    if let Some(d) = &mut gfx.dnd {
        output.platform_output.commands.retain(|c| match c {
            egui::OutputCommand::CopyText(text) => {
                if !files_on_clipboard {
                    d.set_clipboard(text.clone());
                }
                false
            }
            _ => true,
        });
    }
    gfx.egui_winit
        .handle_platform_output(&gfx.window, output.platform_output);

    let mut deltas = std::mem::take(&mut output.textures_delta);
    for (id, per_id) in &deltas.set {
        for delta in per_id {
            gfx.egui_renderer
                .set_texture(gfx.renderer.queue, gfx.renderer.command_pool, *id, delta)
                .map_err(|e| anyhow!("egui set_texture: {e}"))?;
        }
    }

    let primitives = gfx
        .egui_ctx
        .tessellate(output.shapes, output.pixels_per_point);

    let bg_raw = cfg.background_linear();
    let bg_sat = config::apply_saturation([bg_raw[0], bg_raw[1], bg_raw[2]], ui_sat);
    let bg_lin = [bg_sat[0], bg_sat[1], bg_sat[2], bg_raw[3]];
    let a = bg_lin[3];
    let bg = if hdr_out {
        [
            bg_lin[0] * ui_scale,
            bg_lin[1] * ui_scale,
            bg_lin[2] * ui_scale,
            1.0,
        ]
    } else {
        [
            config::linear_to_srgb(bg_lin[0]),
            config::linear_to_srgb(bg_lin[1]),
            config::linear_to_srgb(bg_lin[2]),
            1.0,
        ]
    };
    let bg = [bg[0] * a, bg[1] * a, bg[2] * a, a];

    let egui_renderer = &mut gfx.egui_renderer;
    let ppp = output.pixels_per_point;
    gfx.renderer
        .render(bg, ui_scale, ui_sat, hdr_draw, prev_draw, |cmd, extent| {
            if let Err(e) = egui_renderer.cmd_draw(cmd, extent, ppp, &primitives) {
                log::error!("egui cmd_draw: {e}");
            }
        })?;

    for id in &deltas.free {
        gfx.egui_renderer
            .free_texture(*id)
            .map_err(|e| anyhow!("egui free_texture: {e}"))?;
    }
    deltas.clear();
    Ok(repaint_after)
}

#[allow(clippy::too_many_arguments)]
fn app_ui(
    root: &mut egui::Ui,
    theme: &browser::Theme,
    settings: &settings::Settings,
    ws: &mut panes::Workspace,
    drives: &mut drives::Drives,
    icons: &mut icons::IconCache,
    sidebar: &mut sidebar::Sidebar,
    preview: &preview::Preview,
    thumbs: &std::cell::RefCell<thumbs::Thumbs>,
    actions_out: &std::cell::RefCell<Vec<browser::Action>>,
    clipboard_filled_flag: bool,
    cut_paths: &std::collections::HashSet<std::path::PathBuf>,
    app_ops: &mut OpsState,
    dir_size: &crate::dir_size::DirSize,
    hdr_rect: &std::cell::Cell<browser::HdrPlaces>,
    want_preview: &std::cell::Cell<Option<(std::path::PathBuf, u32)>>,
    paste_key_flag: &mut bool,
    chooser: &mut Option<chooser::State>,
) {
    root.ctx().data_mut(|d| d.insert_temp(egui::Id::new(browser::ANIMATIONS), settings.animations));
    // Read before this frame's clicks move the keys: a press outside the sidebar, the preview or
    // a text field takes them away below, and that click only brings the keys to the list.
    let keys_elsewhere = sidebar.focused || app_ops.preview_focused || root.ctx().text_edit_focused();
    // Any modal up? Computed before anything reads the keyboard, so dialogs and panes cannot
    // both act on the same keystroke.
    help::handle_key(root.ctx());
    if chooser.is_none() {
        settings_ui::handle_key(root.ctx());
    }
    let dialog_open = help::is_open(root.ctx())
        || settings_ui::is_open(root.ctx())
        || app_ops.pending_delete.is_some()
        || app_ops.pending_conflict.is_some()
        || app_ops.pending_error.is_some()
        || app_ops.open_with.is_some()
        || app_ops.properties.is_some()
        || app_ops.tags.is_some()
        || app_ops.convert.is_some()
        || app_ops.batch_rename.is_some()
        || app_ops.editor_prompt.is_some()
        || app_ops.mount_dialog.is_some()
        || chooser.as_ref().is_some_and(|c| c.replace.is_some());
    // The command palette: not over another dialog, and not in the file chooser, which keeps
    // only some of the commands.
    if chooser.is_none() && !dialog_open && palette::toggle_pressed(root.ctx()) {
        app_ops.palette = if app_ops.palette.is_some() { None } else { Some(palette::Palette::default()) };
    }
    let modal_open = dialog_open || app_ops.palette.is_some();

    // Escape says no to the program that asked, once there is nothing smaller for it to close:
    // a filter being typed, a rename, the path field or a question. Read before the pane, which
    // takes Escape for those.
    if let Some(c) = chooser.as_mut() {
        let tab = ws.active_pane().tab_ref();
        let idle = tab.typeahead.is_empty() && !tab.search_open && tab.renaming.is_none() && tab.path_edit.is_none();
        if idle && !modal_open && !sidebar.focused && !app_ops.preview_focused && !root.ctx().text_edit_focused() && root.input(|i| i.key_pressed(egui::Key::Escape)) {
            c.cancel();
        }
    }

    // Taken, not borrowed: one keystroke must cause exactly one paste. A modal owns the
    // keyboard outright, so the press is swallowed rather than queued.
    let paste_key = std::mem::take(paste_key_flag) && !modal_open;

    // Undo/redo. Handled here rather than in the per-pane handler because it is app-global:
    // it must work whichever pane is active, and the per-pane handler is skipped entirely
    // when a pane is inactive. Suppressed while a text field has focus so Ctrl+Z inside a
    // rename box is not hijacked. See handle_shortcuts for why this tests keyboard input
    // rather than focus.
    if !root.ctx().text_edit_focused() && !modal_open && chooser.is_none() {
        let (undo_key, redo_key) = root.input(|i| {
            (
                i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                (i.modifiers.ctrl && i.key_pressed(egui::Key::Y))
                    || (i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z)),
            )
        });
        if undo_key {
            match app_ops.undo.pop() {
                Some(rec) => apply_reversal(app_ops, rec, Reversal::Undo),
                None => {
                    app_ops.toast = Some(("Nothing to undo".into(), std::time::Instant::now()))
                }
            }
        } else if redo_key {
            match app_ops.redo.pop() {
                Some(rec) => apply_reversal(app_ops, rec, Reversal::Redo),
                None => {
                    app_ops.toast = Some(("Nothing to redo".into(), std::time::Instant::now()))
                }
            }
        }
    }

    // Pane cycling: Ctrl+Tab forward, Ctrl+Shift+Tab back (F6/Shift+F6 as secondary).
    // Ctrl, not Alt, on purpose: a compositor binding commonly owns Alt+Tab (a
    // window switcher eats it before the app ever sees it), and plain Tab drives egui's widget
    // focus. Tabs cycle on Ctrl+PgUp/PgDn, so Ctrl+Tab is free for panes here.
    let (cycle_next, cycle_prev) = root.input_mut(|i| {
        let tab = i.key_pressed(egui::Key::Tab) && i.modifiers.ctrl && !i.modifiers.alt;
        let next = tab && !i.modifiers.shift;
        let prev = tab && i.modifiers.shift;
        if next || prev {
            i.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Tab, .. }));
        }
        (next, prev)
    });
    // Ctrl+Alt+arrows: the pane that lies that way on screen; left of the leftmost, the sidebar,
    // and right of the sidebar, the pane again. F6: into the sidebar and back.
    let keys_free = !modal_open && !root.ctx().text_edit_focused() && !egui::Popup::is_any_open(root.ctx());
    let (to, f6) = root.input_mut(|i| {
        let ctrl_alt = i.modifiers.ctrl && i.modifiers.alt && !i.modifiers.shift;
        let to = [
            (egui::Key::ArrowLeft, panes::Dir::Left),
            (egui::Key::ArrowRight, panes::Dir::Right),
            (egui::Key::ArrowUp, panes::Dir::Up),
            (egui::Key::ArrowDown, panes::Dir::Down),
        ]
        .into_iter()
        .find(|(k, _)| ctrl_alt && keys_free && i.key_pressed(*k))
        .map(|(k, d)| {
            i.events.retain(|e| !matches!(e, egui::Event::Key { key, .. } if *key == k));
            d
        });
        (to, keys_free && i.modifiers.is_none() && i.key_pressed(egui::Key::F6))
    });
    let sidebar_there = !ws.sidebar_hidden;
    if f6 && (sidebar_there || sidebar.focused) {
        sidebar.focus(!sidebar.focused);
        app_ops.preview_focused = false;
    }
    // The preview is right of the rightmost pane, as the sidebar is left of the leftmost.
    let preview_there = app_ops.preview_rect.is_some();
    match to {
        Some(panes::Dir::Left) if app_ops.preview_focused => app_ops.preview_focused = false,
        Some(_) if app_ops.preview_focused => {}
        Some(panes::Dir::Right) if sidebar.focused => sidebar.focus(false),
        Some(_) if sidebar.focused => {}
        Some(d) => match ws.neighbor(d) {
            Some(i) => ws.active = i,
            None if d == panes::Dir::Left && sidebar_there => sidebar.focus(true),
            None if d == panes::Dir::Right && preview_there => app_ops.preview_focused = true,
            None => {}
        },
        None => {}
    }
    if app_ops.preview_focused && keys_free && root.input(|i| i.key_pressed(egui::Key::Escape)) {
        app_ops.preview_focused = false;
    }
    // Space hides the preview from inside it too, as it does from the list, and the keys go back
    // to the pane. Taken out of the input, the text " " it also makes included: the pane, which
    // has the keys again this frame, would read that as Space and show the preview again.
    if app_ops.preview_focused && keys_free && root.input(|i| i.modifiers.is_none() && i.key_pressed(egui::Key::Space)) {
        root.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Space, .. }) && !matches!(e, egui::Event::Text(t) if t == " ")));
        ws.preview_open = false;
        app_ops.preview_focused = false;
    }
    if cycle_next || cycle_prev {
        sidebar.focus(false);
        app_ops.preview_focused = false;
    }
    // F3 splits the pane you are in side by side, Shift+F3 one above the other, however many
    // there are, as the buttons do; Ctrl+Shift+W closes it. F9 hides and shows the sidebar.
    if !modal_open && chooser.is_none() {
        let (f3, shift, close, f9) = root.input(|i| {
            (
                i.key_pressed(egui::Key::F3),
                i.modifiers.shift,
                i.modifiers.ctrl && i.modifiers.shift && !i.modifiers.alt && i.key_pressed(egui::Key::W),
                i.key_pressed(egui::Key::F9),
            )
        });
        if f3 {
            ws.split(ws.active, if shift { panes::SplitDir::Vertical } else { panes::SplitDir::Horizontal });
        }
        if close && ws.panes.len() > 1 {
            ws.close(ws.active);
        }
        if f9 {
            ws.sidebar_hidden = !ws.sidebar_hidden;
            sidebar.focus(false);
        }
    }
    if (cycle_next || cycle_prev) && ws.panes.len() > 1 {
        let order = ws.visual_order();
        if let Some(pos) = order.iter().position(|&x| x == ws.active) {
            let next_pos = if cycle_next {
                (pos + 1) % order.len()
            } else {
                (pos + order.len() - 1) % order.len()
            };
            ws.active = order[next_pos];
        }
    }

    let full = root.max_rect();
    const STATUS_H: f32 = 24.0;

    // --- status bar (bottom, global) ---
    let status_rect =
        egui::Rect::from_min_max(egui::pos2(full.min.x, full.max.y - STATUS_H), full.max);
    let mut sui = root.new_child(
        egui::UiBuilder::new()
            .max_rect(status_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    // Toasts fade after a few seconds; expiry is checked here rather than on a timer.
    let toast = app_ops
        .toast
        .as_ref()
        .filter(|(_, t)| t.elapsed() < std::time::Duration::from_secs(4))
        .map(|(m, _)| m.clone());
    // A frame when it is due to go, or it stays up until something else draws.
    if let Some((_, t)) = &app_ops.toast {
        if let Some(left) = std::time::Duration::from_secs(4).checked_sub(t.elapsed()) {
            root.ctx().request_repaint_after(left);
        }
    }
    let toggle_preview = status_bar(&mut sui, theme, ws, drives, toast.as_deref(), dir_size, actions_out, chooser.as_ref());
    if toggle_preview {
        ws.preview_open = !ws.preview_open;
    }

    // --- the chooser's bar (above the status bar): what will be chosen, and the buttons ---
    let bar_h = chooser.as_ref().map_or(0.0, |c| c.bar_height());
    if let Some(c) = chooser.as_mut() {
        let bar_rect = egui::Rect::from_min_max(
            egui::pos2(full.min.x, full.max.y - STATUS_H - bar_h),
            egui::pos2(full.max.x, full.max.y - STATUS_H),
        );
        let mut bar_ui = root.new_child(egui::UiBuilder::new().max_rect(bar_rect).layout(egui::Layout::top_down(egui::Align::Min)));
        let tab = ws.active_pane().tab_ref();
        let marked = browser::selected_entries(tab);
        let here = tab.path().to_path_buf();
        c.show_bar(&mut bar_ui, theme, &here, &marked, modal_open);
    }

    let body_bottom = full.max.y - STATUS_H - 4.0 - bar_h;

    // --- sidebar (left, global) ---
    // F9 slides it out past the window's left edge and back, at its full width all the way, the
    // panes' left edge following it. Put away, nothing is drawn and there is nothing to drag;
    // it comes back at the width it had.
    let side_out = browser::drawer(root.ctx(), egui::Id::new("sidebar-drawer"), !ws.sidebar_hidden, settings.animations);
    let side_w = ws.sidebar_width * side_out;
    let side_rect =
        egui::Rect::from_min_max(full.min, egui::pos2(full.min.x + side_w, body_bottom));
    // Where it is laid out: its full width, ending where the part showing ends.
    let side_full = side_rect.with_min_x(side_rect.max.x - ws.sidebar_width);
    let mut side_ui = root.new_child(
        egui::UiBuilder::new()
            .max_rect(side_full)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    side_ui.set_clip_rect(side_ui.clip_rect().intersect(side_rect));
    let current_dir = ws.active_pane().tab_ref().path().to_path_buf();
    if side_out <= 0.0 {
    } else if let Some(path) = {
        // The sidebar has the keys while it has the focus and nothing over it does.
        let keys = sidebar.focused && !modal_open && !root.ctx().text_edit_focused() && !egui::Popup::is_any_open(root.ctx());
        sidebar.animations = settings.animations;
        sidebar.show(&mut side_ui, drives, icons, theme, &current_dir, keys)
    } {
        // Per the spec, the sidebar navigates the ACTIVE pane.
        ws.active_pane().tab().navigate(path);
    }
    if let Some(folder) = sidebar.take_disk_map_request() {
        let pane = ws.active_pane();
        pane.tab().navigate(folder);
        pane.map.get_or_insert_with(diskmap::Map::new);
    }
    if let Some(search) = sidebar.take_search_request() {
        let pane = ws.active_pane();
        pane.map = None;
        search.run(pane.tab());
    }
    if let Some(tag) = sidebar.take_untag_request() {
        let attrs = tags::without(&tag);
        if !attrs.is_empty() {
            app_ops.ops.submit(fileops::Request { kind: fileops::OpKind::SetAttr, attrs, ..Default::default() });
        }
    }
    if sidebar.take_empty_trash_request() {
        // The same question the trash view's own Empty Trash asks.
        app_ops.pending_delete = Some((Confirm::EmptyTrash, false));
    }
    if let Some(req) = sidebar.take_drive_request() {
        drive_request(req, ws, drives, app_ops);
    }
    if sidebar.focused && root.input(|i| i.pointer.any_pressed()) && root.ctx().pointer_interact_pos().is_some_and(|p| !side_rect.contains(p)) {
        sidebar.focus(false);
    }
    // Draggable divider between sidebar and workspace.
    let grip = egui::Rect::from_min_max(
        egui::pos2(side_rect.max.x - 3.0, side_rect.min.y),
        egui::pos2(side_rect.max.x + 3.0, side_rect.max.y),
    );
    // Only all the way out can it be dragged wider or narrower.
    let side_settled = !ws.sidebar_hidden && side_out >= 1.0;
    let grip_resp = root.interact(grip, root.id().with("sidebar-grip"), if side_settled { egui::Sense::drag() } else { egui::Sense::hover() });
    if side_settled && (grip_resp.hovered() || grip_resp.dragged()) {
        root.ctx()
            .set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if grip_resp.dragged() {
        ws.sidebar_width = (side_w + grip_resp.drag_delta().x).clamp(140.0, 600.0);
    }
    if side_out > 0.0 { root.painter().line_segment(
        [
            egui::pos2(side_rect.max.x, side_rect.min.y),
            egui::pos2(side_rect.max.x, side_rect.max.y),
        ],
        egui::Stroke::new(
            1.0,
            if grip_resp.hovered() || grip_resp.dragged() {
                theme.accent
            } else {
                theme.text.gamma_multiply(0.15)
            },
        ),
    ); }

    // Ctrl+E edits the selected file in the preview pane, opening the pane first if it is shut.
    let mut edit_key = std::mem::take(&mut app_ops.edit_next);
    if chooser.is_none() && !modal_open && !root.ctx().text_edit_focused() && root.input(|i| i.modifiers.command && i.key_pressed(egui::Key::E)) {
        if ws.preview_open {
            edit_key = true;
        } else {
            ws.preview_open = true;
            app_ops.edit_next = true;
        }
    }
    // Each pane shows its folder's view: applied before the panes are drawn, and once more after,
    // so a folder opened this frame never shows a frame in the last one's view.
    let per_folder = settings.view_per == settings::ViewPer::Folder;
    if per_folder {
        for pane in &mut ws.panes {
            app_ops.views.sync(pane, chooser.is_none());
        }
    }
    let views_cell = std::cell::RefCell::new(std::mem::take(&mut app_ops.views));
    let editor_cell = std::cell::RefCell::new(app_ops.editor.take());
    let editor_event = std::cell::Cell::new(None);

    let sidebar_targets = sidebar.targets();
    // Whether the list already had the keys before this frame's input: the window focused last
    // frame as well as now, and no dialog, menu, text field, sidebar or preview holding them. A
    // click that brings the keys here (or closes a menu, or leaves a field) does only that and
    // never renames.
    let focused = root.input(|i| i.focused);
    let focus_id = egui::Id::new("window-focused-last-frame");
    let focused_before = root.ctx().data_mut(|d| std::mem::replace(d.get_temp_mut_or(focus_id, focused), focused));
    let keys_settled = focused
        && focused_before
        && !modal_open
        && !egui::Popup::is_any_open(root.ctx())
        && !keys_elsewhere;
    let view = browser::View {
        keys_settled,
        theme,
        settings,
        preview,
        hdr_rect,
        want_preview,
        thumbs,
        actions: actions_out,
        clipboard_filled: clipboard_filled_flag,
        clipboard_pastable: app_ops.pastable.is_some(),
        cut: cut_paths,
        dir_size,
        // An open menu has the keyboard too: its arrows and Enter are not the list's. So does
        // the sidebar while it has the focus.
        modal_open: modal_open || egui::Popup::is_any_open(root.ctx()) || sidebar.focused || app_ops.preview_focused,
        preview_focused: app_ops.preview_focused && !modal_open && !egui::Popup::is_any_open(root.ctx()),
        paste_key,
        chooser: chooser.as_ref(),
        sidebar_targets: &sidebar_targets,
        editor: &editor_cell,
        editor_event: &editor_event,
        edit_key,
        views: (per_folder && chooser.is_none()).then_some(&views_cell),
    };

    // --- preview panel (right, window-level) ---
    // It shows the ACTIVE pane's selection, so one panel and one GPU texture serve every
    // pane. A panel per pane was tried first; one shared panel read better.
    use crate::panes::{MIN_LIST_W, MIN_PREVIEW_W};
    let body_right = full.max.x;
    let can_show = ws.preview_open && (body_right - side_rect.max.x) > MIN_PREVIEW_W + MIN_LIST_W;
    // It slides out past the window's right edge and back as the sidebar does, at its full
    // width, the panes' right edge following it. Its width is worked out the same whether it is
    // coming or going, so it leaves at the width it had.
    let preview_out = browser::drawer(root.ctx(), egui::Id::new("preview-drawer"), can_show, settings.animations);
    let preview_w = ws.preview_w.clamp(
        MIN_PREVIEW_W,
        (body_right - side_rect.max.x - MIN_LIST_W).max(MIN_PREVIEW_W),
    );
    let shown_w = (preview_w + 6.0) * preview_out;
    let work_right = body_right - shown_w;
    let work_rect = egui::Rect::from_min_max(
        egui::pos2(side_rect.max.x + 6.0, full.min.y),
        egui::pos2(work_right, body_bottom),
    );
    browser::show_workspace(root, ws, icons, &view, work_rect);
    if per_folder {
        let mut views = views_cell.borrow_mut();
        for pane in &mut ws.panes {
            views.sync(pane, chooser.is_none());
        }
    }

    if preview_out > 0.0 {
        let split_x = body_right - shown_w + 6.0;
        let grip = egui::Rect::from_min_max(
            egui::pos2(split_x - 5.0, full.min.y),
            egui::pos2(split_x - 1.0, body_bottom),
        );
        // Only all the way out can it be dragged wider or narrower.
        let settled = can_show && preview_out >= 1.0;
        let gr = root.interact(grip, root.id().with("preview-grip"), if settled { egui::Sense::drag() } else { egui::Sense::hover() });
        if settled && (gr.hovered() || gr.dragged()) {
            root.ctx()
                .set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            root.painter()
                .rect_filled(grip, 0.0, theme.accent.gamma_multiply(0.5));
        }
        if gr.dragged() {
            let max = (body_right - side_rect.max.x - MIN_LIST_W).max(MIN_PREVIEW_W);
            ws.preview_w = (preview_w - gr.drag_delta().x).clamp(MIN_PREVIEW_W, max);
        }

        // Laid out at its full width, which runs past the window's edge while it slides.
        let prect = egui::Rect::from_min_max(
            egui::pos2(split_x, full.min.y),
            egui::pos2(split_x + preview_w, body_bottom),
        );
        let mut pui = root.new_child(
            egui::UiBuilder::new()
                .max_rect(prect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        let active = &ws.panes[ws.active.min(ws.panes.len() - 1)];
        browser::show_preview(&mut pui, active, &view, icons);
        if can_show {
            app_ops.preview_rect = Some(prect.with_max_x(body_right));
        } else {
            // On its way out it has neither the keys nor the clicks.
            app_ops.preview_rect = None;
            app_ops.preview_focused = false;
        }
    } else {
        app_ops.preview_rect = None;
        app_ops.preview_focused = false;
    }
    if let Some(prect) = app_ops.preview_rect {
        if root.input(|i| i.pointer.any_pressed()) && !modal_open {
            if let Some(p) = root.ctx().pointer_interact_pos() {
                app_ops.preview_focused = prect.contains(p);
            }
        }
    }
    app_ops.editor = editor_cell.into_inner();
    app_ops.views = views_cell.into_inner();
    editor_after_frame(root.ctx(), ws, app_ops, editor_event.take(), want_preview, theme);

    // --- Drag overlay ---
    if root.input(|i| i.key_pressed(egui::Key::Escape)) {
        root.ctx().memory_mut(|m| m.data.remove_temp::<browser::DragPayload>(egui::Id::new("dnd")));
    }
    
    // Where the drop would land, named by whatever is under the pointer this frame.
    let target = root.ctx().data_mut(|d| d.remove_temp::<std::path::PathBuf>(egui::Id::new(browser::DROP_TARGET)));
    if let Some(payload) = root.ctx().memory(|m| m.data.get_temp::<browser::DragPayload>(egui::Id::new("dnd"))) {
        if let Some(pos) = root.ctx().pointer_interact_pos() {
            let copy = root.input(|i| i.modifiers.ctrl);
            let n = payload.source_paths.len();
            let items = if n == 1 { "1 item".to_string() } else { format!("{n} items") };
            let to = target
                .as_ref()
                .map(|t| format!(" to {}", t.file_name().map_or_else(|| t.to_string_lossy().into_owned(), |f| f.to_string_lossy().into_owned())))
                .unwrap_or_default();
            let text = if payload.secondary {
                format!("☰ Options for {items}{to}")
            } else if copy {
                format!("➕ Copy {items}{to}")
            } else {
                format!("↗ Move {items}{to}")
            };
            
            egui::Area::new(egui::Id::new("drag_tooltip"))
                .fixed_pos(pos + egui::vec2(16.0, 16.0))
                .order(egui::Order::Tooltip)
                .show(root.ctx(), |ui| {
                    egui::Frame::window(ui.style())
                        .fill(ui.visuals().window_fill().gamma_multiply(0.85))
                        .stroke(egui::Stroke::new(1.0, theme.accent))
                        
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(text).color(theme.text).strong());
                        });
                });
        }
    }

    ops_windows(root.ctx(), app_ops, theme);
    mount_dialog(root.ctx(), app_ops, drives, theme);
    // A batch just renamed: the folder read again, and the new names selected (by their path
    // from the folder, for rows in a folder open in the tree).
    if let Some(paths) = app_ops.renamed.take() {
        let tab = ws.active_pane().tab();
        tab.reload_all();
        let here = tab.path().to_path_buf();
        tab.selection = paths.iter().filter_map(|p| p.strip_prefix(&here).ok()).map(|p| p.to_string_lossy().into_owned()).collect();
    }
    help::show(root.ctx(), theme, &settings.date_format, &settings.keys);
    settings_ui::show(root.ctx(), theme, settings);
    if let Some(p) = app_ops.palette.as_mut() {
        let (preview_open, sidebar_shown) = (ws.preview_open, !ws.sidebar_hidden);
        let grid = ws.active_pane().zoom >= panes::GRID_THRESHOLD;
        let tree = ws.active_pane().is_tree();
        let groups = ws.active_pane().groups;
        let map = ws.active_pane().map.is_some();
        let hidden = ws.active_pane().show_hidden;
        let closed: Vec<std::path::PathBuf> = ws.active_pane().closed_tabs.iter().rev().filter(|p| p.is_dir()).cloned().collect();
        let tabs = ws.active_pane().tabs.len();
        let other_panes: Vec<(usize, usize, std::path::PathBuf)> = ws
            .visual_order()
            .into_iter()
            .enumerate()
            .filter(|&(_, idx)| idx != ws.active)
            .map(|(pos, idx)| (idx, pos + 1, ws.panes[idx].tab_ref().path().to_path_buf()))
            .collect();
        let custom_widths = {
            let p = ws.active_pane();
            match settings.column_widths {
                settings::ColumnWidths::Auto => colstate::has_widths(p.tab_ref().path()),
                settings::ColumnWidths::Manual => {
                    p.col_name_w != panes::DEFAULT_COL_NAME_W
                        || p.col_size_w != panes::DEFAULT_COL_SIZE_W
                        || p.col_modified_w != 0.0
                        || !p.col_extra_w.is_empty()
                }
            }
        };
        let tab = ws.active_pane().tab_ref();
        let marked = browser::selected_entries(tab);
        let here_path = tab.path().to_path_buf();
        let in_trash = fileops::in_trash(tab.path());
        let is_folder = matches!(marked.as_slice(), [(p, d)] if *d || archive::opens_as_folder(p));
        let per_folder_view = settings.view_per == settings::ViewPer::Folder;
        let view_own = app_ops.views.own(tab.path());
        // The folder "Add to the sidebar" adds: the one marked, or this one.
        let folder = match marked.as_slice() {
            [(p, true)] => p.clone(),
            _ => tab.path().to_path_buf(),
        };
        let sorts = {
            use model::SortKey;
            let mut sorts = vec![("Name", SortKey::Name)];
            for c in columns::for_folder(&colstate::shown(&settings.columns), tab.path(), &colstate::order()) {
                let key = match c {
                    columns::Column::Size => SortKey::Size,
                    columns::Column::Modified => SortKey::Modified,
                    c if c.sortable() && c != columns::Column::Usage => SortKey::Extra(c),
                    _ => continue,
                };
                sorts.push((c.title(), key));
            }
            sorts
        };
        let state = palette::State {
            files: !marked.is_empty() && !in_trash && marked.iter().all(|(_, d)| !d),
            folder: is_folder,
            archive: !in_trash && matches!(marked.as_slice(), [(p, false)] if fileops::is_archive(p)),
            trashed: in_trash && !marked.is_empty(),
            in_trash,
            closed,
            hidden,
            preview: preview_open,
            sidebar: sidebar_shown,
            grid,
            tree,
            map,
            groups,
            sorts,
            sort: tab.listing.sort,
            sections: sidebar.targets().into_iter().map(|t| {
                let there = t.paths.contains(&folder);
                (t.title, t.index, there)
            }).collect(),
            kind: tab.kind,
            shown: colstate::shown(&settings.columns),
            other_panes,
            other_windows: windows::others(root.ctx()),
            custom_widths,
            columns_ticked: colstate::ticked(&settings.columns),
            per_folder_view,
            view_own: view_own.is_some(),
            view_subfolders: view_own.is_some_and(|v| v.subfolders),
            hdr_preview: preview.is_hdr && matches!(preview.shown, preview::Shown::Hdr),
            sdr_preview: preview.show_sdr.get(),
            taggable: !marked.is_empty() && !in_trash && !tab.admin && archive::split(tab.path()).is_none(),
            pictures: !in_trash && !tab.admin && archive::split(tab.path()).is_none() && marked.iter().all(|(_, dir)| !dir) && convert::convertible(marked.iter().map(|(p, _)| p.as_path())),
            image: matches!(marked.as_slice(), [(p, false)] if browser::image_here(p, tab)),
            viewable: !in_trash && archive::split(tab.path()).is_none() && marked.iter().all(|(_, dir)| !dir) && paper::viewable(marked.iter().map(|(p, _)| p.as_path())),
            wallpaper: !in_trash && archive::split(tab.path()).is_none() && matches!(marked.as_slice(), [(p, false)] if paper::can_be_wallpaper(p)),
            searching: browser::can_save_search(tab),
            volumes: drives.volumes().filter(|v| !sidebar.is_hidden(&v.keys)).cloned().collect(),
            keys: settings.keys.clone(),
            actions: {
                // An action is for what is marked, or, with nothing marked, for the folder.
                settings
                    .actions
                    .iter()
                    .map(|a| {
                        let ok = !tab.admin && if marked.is_empty() { actions::applies_here(a) } else { actions::applies(a, &marked) };
                        (a.name.clone(), ok)
                    })
                    .collect()
            },
            marked: ws.active_pane().tab_ref().selection.len(),
            clipboard: clipboard_filled_flag,
            panes: ws.panes.len(),
            tabs,
            undo: !app_ops.undo.is_empty(),
            redo: !app_ops.redo.is_empty(),
            places: {
                // The open tabs, the sidebar's places, then every folder visited, latest first.
                let mut places = Vec::new();
                for pane in &ws.panes {
                    for t in &pane.tabs {
                        places.push((t.path().to_path_buf(), "tab"));
                    }
                }
                for target in sidebar.targets() {
                    places.extend(target.paths.into_iter().map(|p| (p, "sidebar")));
                }
                for pane in &ws.panes {
                    for t in &pane.tabs {
                        places.extend(t.history.iter().rev().map(|p| (p.clone(), "visited")));
                    }
                }
                places
            },
        };
        if p.wants_apps() {
            let files: Vec<std::path::PathBuf> = marked.iter().map(|(p, _)| p.clone()).collect();
            p.set_apps(apps::candidates_for(&files));
        }
        let (pick, close) = palette::show(root.ctx(), p, &state);
        if close {
            app_ops.palette = None;
        }
        if pick.is_some() {
            sidebar.focus(false);
            app_ops.preview_focused = false;
        }
        match pick {
            Some(palette::Pick::Fire(palette::Fire::Split(dir))) => ws.split(ws.active, dir),
            Some(palette::Pick::Fire(palette::Fire::ResetColumnWidths)) => {
                let pane = ws.active_pane();
                match settings.column_widths {
                    settings::ColumnWidths::Auto => colstate::clear_widths(pane.tab_ref().path()),
                    settings::ColumnWidths::Manual => {
                        pane.col_name_w = panes::DEFAULT_COL_NAME_W;
                        pane.col_size_w = panes::DEFAULT_COL_SIZE_W;
                        pane.col_modified_w = 0.0;
                        pane.col_extra_w.clear();
                    }
                }
            }
            Some(palette::Pick::Fire(palette::Fire::Menu(m))) => palette_menu(m, ws, actions_out),
            Some(palette::Pick::Fire(palette::Fire::PreviewSdr)) => preview.show_sdr.set(!preview.show_sdr.get()),
            Some(palette::Pick::Fire(palette::Fire::Select(how))) => {
                let pane = ws.active_pane();
                let visible = browser::visible_indices(pane.tab_ref(), pane.show_hidden, chooser.as_ref());
                let n = match how {
                    palette::Select::SameType => browser::select_same_type(pane.tab(), &visible),
                    palette::Select::Invert => browser::invert_selection(pane.tab(), &visible),
                };
                if n == 0 {
                    actions_out.borrow_mut().push(browser::Action::Toast("Nothing marked".into()));
                }
            }
            Some(palette::Pick::SelectMatching(pattern)) => {
                let pane = ws.active_pane();
                let visible = browser::visible_indices(pane.tab_ref(), pane.show_hidden, chooser.as_ref());
                if browser::select_where(pane.tab(), &visible, |e| browser::glob_match(&pattern, &e.name)) == 0 {
                    actions_out.borrow_mut().push(browser::Action::Toast(format!("Nothing matches {pattern}")));
                }
            }
            Some(palette::Pick::NewFile(template)) => {
                let tab = ws.active_pane().tab();
                let action = match template {
                    Some(t) => browser::create_from_template(tab, &t),
                    None => browser::create_here(tab, false),
                };
                actions_out.borrow_mut().push(action);
            }
            Some(palette::Pick::Fire(f)) => {
                app_ops.palette_fire = Some(f);
                root.ctx().request_repaint();
            }
            Some(palette::Pick::Action(name)) => {
                if let Some(a) = settings.actions.iter().find(|a| a.name == name) {
                    let commands = if marked.is_empty() {
                        actions::commands_here(a, &here_path)
                    } else {
                        actions::commands(a, &marked.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>())
                    };
                    actions_out.borrow_mut().push(browser::Action::Custom(name, commands));
                }
            }
            Some(palette::Pick::Refused(why)) => actions_out.borrow_mut().push(browser::Action::Toast(why)),
            Some(palette::Pick::SetKey(label)) => settings_ui::set_key(root.ctx(), &label),
            Some(palette::Pick::Go(path)) => ws.active_pane().tab().navigate(path),
            Some(palette::Pick::Mount(volume)) => drive_request(mounting::Request::Mount(volume), ws, drives, app_ops),
            Some(palette::Pick::Sort(key, ascending)) => {
                let tab = ws.active_pane().tab();
                tab.listing.sort = model::SortSpec { key, ascending };
                tab.listing.apply_sort();
            }
            Some(palette::Pick::Launch(app)) => {
                for (t, _) in &marked {
                    recent::log(t);
                }
                apps::launch_many(&app, &marked.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>());
            }
            Some(palette::Pick::OtherApp) => {
                actions_out.borrow_mut().push(browser::Action::OpenWith(marked.iter().map(|(p, _)| p.clone()).collect()));
            }
            Some(palette::Pick::Compress(format)) => {
                let paths: Vec<std::path::PathBuf> = marked.iter().map(|(p, _)| p.clone()).collect();
                let parent = paths[0].parent().map(|p| p.to_path_buf()).unwrap_or_else(|| ws.active_pane().tab_ref().path().to_path_buf());
                let mut req = fileops::Request::new(fileops::OpKind::Compress, paths, Some(parent));
                req.format = Some(format.to_string());
                actions_out.borrow_mut().push(browser::Action::Submit(req));
            }
            Some(palette::Pick::Sidebar(index)) => {
                actions_out.borrow_mut().push(browser::Action::AddToSidebar { index, path: folder });
            }
            Some(palette::Pick::Kind(k)) => ws.active_pane().tab().kind = k,
            Some(palette::Pick::Column(c)) => {
                let mut shown = colstate::shown(&settings.columns);
                if shown.contains(&c) {
                    shown.retain(|x| *x != c);
                } else {
                    shown.push(c);
                }
                colstate::set_shown(&settings.columns, Some(&shown));
                columns::update_fill(settings.folder_sizes, &settings.columns);
            }
            Some(palette::Pick::ResetColumns) => {
                colstate::set_shown(&settings.columns, None);
                columns::update_fill(settings.folder_sizes, &settings.columns);
            }
            Some(palette::Pick::MoveTabToPane(dest)) => {
                if dest < ws.panes.len() && dest != ws.active {
                    let from = ws.active;
                    let t = ws.panes[from].active_tab;
                    let at = ws.panes[dest].tabs.len();
                    ws.drop_tab(from, t, panes::TabDrop::Strip(dest, at), false);
                }
            }
            Some(palette::Pick::MoveTabToWindow(pid)) => {
                let from = ws.active;
                let t = ws.panes[from].active_tab;
                let path = ws.panes[from].tab_ref().path().to_path_buf();
                if windows::send_tab(pid, None, &path) {
                    if ws.panes.len() == 1 && ws.panes[from].tabs.len() == 1 {
                        actions_out.borrow_mut().push(browser::Action::CloseWindow);
                    } else {
                        let _ = ws.drop_tab(from, t, panes::TabDrop::Window, false);
                    }
                } else {
                    actions_out.borrow_mut().push(browser::Action::Toast("That window did not answer".into()));
                }
            }
            Some(palette::Pick::MoveTabNewWindow) => {
                let from = ws.active;
                let t = ws.panes[from].active_tab;
                if let Some(folder) = ws.drop_tab(from, t, panes::TabDrop::Window, false) {
                    actions_out.borrow_mut().push(browser::Action::NewWindow(folder));
                }
            }
            Some(palette::Pick::Transfer { pane: dest_pane, copy }) => {
                if dest_pane < ws.panes.len() && dest_pane != ws.active {
                    let sources = browser::selected_paths(ws.active_pane().tab_ref());
                    let dest = ws.panes[dest_pane].tab_ref().path().to_path_buf();
                    if !sources.is_empty() {
                        if copy && fileops::in_trash(&dest) {
                            actions_out.borrow_mut().push(browser::Action::Toast("Cannot copy into the trash".into()));
                        } else {
                            actions_out.borrow_mut().push(browser::Action::Drop { sources, dest, copy });
                        }
                    }
                }
            }
            Some(palette::Pick::FolderView(choice)) => {
                let here = ws.active_pane().tab_ref().path().to_path_buf();
                match choice {
                    palette::FolderViewPick::Subfolders => {
                        let on = !app_ops.views.own(&here).is_some_and(|v| v.subfolders);
                        app_ops.views.set_subfolders(&here, on);
                    }
                    palette::FolderViewPick::Default => {
                        let look = app_ops.views.effective(&here);
                        app_ops.views.set_default(look);
                    }
                    palette::FolderViewPick::Forget => {
                        app_ops.views.forget(&here);
                    }
                }
            }
            Some(palette::Pick::Reopen(path)) => {
                let pane = ws.active_pane();
                if let Some(i) = pane.closed_tabs.iter().rposition(|p| *p == path) {
                    pane.closed_tabs.remove(i);
                }
                pane.open_tab(path);
            }
            None => {}
        }
    }
    if let Some(c) = chooser.as_mut() {
        c.show_replace(root.ctx(), theme);
    }
}

/// The right-click menu's actions picked in the palette, on what is marked in the pane you are in.
fn palette_menu(m: palette::Menu, ws: &mut panes::Workspace, actions: &std::cell::RefCell<Vec<browser::Action>>) {
    if m == palette::Menu::Groups {
        let pane = ws.active_pane();
        pane.groups = !pane.groups;
        return;
    }
    let tab = ws.active_pane().tab();
    let paths = browser::selected_paths(tab);
    let action = match m {
        palette::Menu::ExtractHere | palette::Menu::ExtractToFolder => {
            let Some(archive) = paths.first().cloned() else { return };
            let parent = archive.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tab.path().to_path_buf());
            let dest = if m == palette::Menu::ExtractHere { parent } else { parent.join(fileops::extract_dir_name(&archive)) };
            browser::Action::Submit(fileops::Request::new(fileops::OpKind::Extract, vec![archive], Some(dest)))
        }
        palette::Menu::NewFile => browser::create_here(tab, false),
        palette::Menu::Restore => browser::Action::Restore(paths),
        palette::Menu::EmptyTrash => browser::Action::EmptyTrash,
        palette::Menu::SearchContents => {
            tab.search_open = true;
            tab.recursive = true;
            tab.contents = true;
            tab.reload();
            return;
        }
        palette::Menu::Groups => return,
        palette::Menu::Tags => browser::Action::Tags(paths),
        palette::Menu::SaveSearch => browser::Action::SaveSearch,
        palette::Menu::Convert => browser::Action::Convert(paths),
        palette::Menu::View => browser::Action::View(paths),
        palette::Menu::MountImage => match paths.into_iter().next() {
            Some(p) => browser::Action::MountImage(p),
            None => return,
        },
        palette::Menu::Wallpaper => match paths.into_iter().next() {
            Some(p) => browser::Action::Wallpaper(p),
            None => return,
        },
        palette::Menu::OpenAdmin => {
            let marked_folder = (paths.len() == 1 && paths[0].is_dir()).then(|| paths[0].clone());
            browser::Action::OpenAdmin(marked_folder.unwrap_or_else(|| tab.path().to_path_buf()))
        }
    };
    actions.borrow_mut().push(action);
}

/// Returns true when the preview toggle was clicked. The toggle lives here because the
/// preview is window-level state and the status bar is the only window-level surface, a
/// dedicated toolbar would cost vertical space this layout deliberately avoids.
#[allow(clippy::too_many_arguments)]
fn status_bar(
    ui: &mut egui::Ui,
    theme: &browser::Theme,
    ws: &mut panes::Workspace,
    drives: &drives::Drives,
    toast: Option<&str>,
    dir_size: &crate::dir_size::DirSize,
    actions: &std::cell::RefCell<Vec<browser::Action>>,
    chooser: Option<&chooser::State>,
) -> bool {
    ui.add_space(8.0);
    // Undo/redo feedback: without it Ctrl+Z on a background pane looks like nothing happened.
    if let Some(msg) = toast {
        ui.label(egui::RichText::new(msg).color(theme.accent_text));
        ui.separator();
    }
    // Selection summary for the active pane.
    let pane = ws.active_pane();
    let tab = pane.tab_ref();
    let count = tab.selection.len();
    if count > 0 {
        let selected = || tab.entries().filter(|e| tab.selection.contains(&e.name));
        let (_, dirs, file_bytes) = model::selection_totals(selected());
        // The folder walk is driven by the preview panel; the status bar just reads whatever
        // result is on hand for this same selection, so the two agree and only one walk runs.
        let roots: Vec<std::path::PathBuf> =
            selected().filter(|e| e.is_dir).map(|e| e.path.clone()).collect();
        // The status bar owns this request rather than the preview panel, which can be
        // closed, otherwise the total would sit at "..." forever waiting on a walk nobody
        // had asked for.
        if dirs > 0 && !dir_size.matches(&roots) {
            actions
                .borrow_mut()
                .push(browser::Action::CalculateDirSize(roots.clone()));
        }
        let (dir_bytes, settled) = if dirs == 0 {
            (0, true)
        } else if dir_size.matches(&roots) {
            (dir_size.bytes, dir_size.done)
        } else {
            (0, false)
        };
        // No repaint forced while the size is still being counted: the walk's progress wakes
        // the loop by itself (`dir_size.poll`), about ten times a second.
        ui.label(format!(
            "{count} selected ({}{})",
            model::human_size(file_bytes + dir_bytes),
            if settled { "" } else { "..." }
        ));
    } else {
        // In the tree, every row shown counts, those in open folders too.
        let visible = browser::shown_count(tab, pane.show_hidden, chooser);
        ui.label(format!("{visible} items"));
    }

    // View mode + zoom for the active pane, so ctrl+scroll has visible feedback.
    let (is_grid, is_tree, zoom) = {
        let p = ws.active_pane();
        (p.is_grid(), p.is_tree(), p.zoom)
    };
    let preview_open = ws.preview_open;
    let mut toggled = false;
    let mut toggle_view = false;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.add_space(8.0);
        // The settings, at the window's own corner: they are the whole window's, not a pane's.
        if chooser.is_none() {
            if glyph::button(ui, glyph::Glyph::Gear, true, "Settings (Ctrl+,)", theme.text.gamma_multiply(0.75), theme.accent_text) {
                settings_ui::open(ui.ctx());
            }
            ui.add_space(2.0);
        }
        if crate::browser::selectable(ui, preview_open, "Preview")
            .on_hover_text("Preview panel")
            .clicked()
        {
            toggled = true;
        }
        ui.separator();
        // Clickable, not just an indicator: ctrl+scroll alone was too hidden to discover.
        if crate::browser::selectable(ui, 
                is_grid,
                egui::RichText::new(format!(
                    "{}  {:.0}px",
                    if is_grid { "Grid" } else if is_tree { "Tree" } else { "List" },
                    zoom
                )),
            )
            .on_hover_text("Click to switch between the list (or tree) and the grid. ctrl+scroll in a pane zooms.")
            .clicked()
        {
            toggle_view = true;
        }
        ui.separator();
        // Drive usage for the active path: used / total (percent). In a narrow window the
        // longest form that fits the room left beside the item count, never drawn over it.
        if let Some(m) = drives.mount_for(ws.active_pane().tab_ref().path()) {
            let (used, total, pct) = (model::human_size(m.used), model::human_size(m.total), m.percent_used());
            let forms = [
                format!("{}: {used} / {total} ({pct:.0}%)", m.display_name()),
                format!("{used} / {total} ({pct:.0}%)"),
                format!("{pct:.0}% used"),
            ];
            let font = egui::TextStyle::Body.resolve(ui.style());
            let room = ui.available_width() - ui.spacing().item_spacing.x;
            let fits = |t: &String| ui.ctx().fonts_mut(|f| f.layout_no_wrap(t.clone(), font.clone(), egui::Color32::WHITE)).size().x <= room;
            if let Some(text) = forms.iter().find(|t| fits(t)) {
                ui.label(egui::RichText::new(text).color(theme.text.gamma_multiply(0.8)))
                    .on_hover_text(&forms[0]);
            }
        }
    });
    if toggle_view {
        use crate::panes::{DEFAULT_ZOOM, GRID_DEFAULT};
        let p = ws.active_pane();
        p.zoom = if p.is_grid() { DEFAULT_ZOOM } else { GRID_DEFAULT };
    }
    toggled
}

/// After an operation touches directories, reload every tab currently showing one of them.
/// (No inotify watch yet; our own operations refreshing immediately covers the common case,
/// external writers still need a manual reload.)
/// Turn a record of what happened into the operation that reverses it.
///
/// Copy is reversed by TRASHING the copies rather than deleting them: undo must never itself
/// be a destructive act you cannot walk back.
fn inverse_request(rec: &fileops::UndoRecord) -> Option<fileops::Request> {
    use fileops::{OpKind, Request, UndoAction};
    match &rec.action {
        UndoAction::Moved(pairs) if !pairs.is_empty() => Some(Request {
            kind: OpKind::MoveExact,
            pairs: pairs.clone(),
            sources: rec.emptied.clone(),
            ..Default::default()
        }),
        UndoAction::Copied(created) if !created.is_empty() => {
            Some(Request::new(OpKind::Trash, created.clone(), None))
        }
        UndoAction::Trashed(items) if !items.is_empty() => Some(Request {
            kind: OpKind::RestoreTrash,
            trash_items: items.clone(),
            ..Default::default()
        }),
        UndoAction::Restored(paths) if !paths.is_empty() => {
            Some(Request::new(OpKind::Trash, paths.clone(), None))
        },
        UndoAction::Renamed { from, to } => Some(Request {
            kind: OpKind::MoveExact,
            pairs: vec![(to.clone(), from.clone())],
            ..Default::default()
        }),
        UndoAction::Mode(before) if !before.is_empty() => Some(Request {
            kind: OpKind::SetMode,
            modes: before.clone(),
            ..Default::default()
        }),
        UndoAction::Attrs(before) if !before.is_empty() => Some(Request {
            kind: OpKind::SetAttr,
            attrs: before.clone(),
            ..Default::default()
        }),
        _ => None,
    }
}

/// Why links to `sources` cannot be made in `dest`, if they cannot: the trash holds only what
/// was trashed, an archive is not changed from here, and a link to what is in an archive (or
/// unpacked from one for the clipboard) would point at nothing that lasts.
fn paste_as_file(gfx: &mut Gfx, ws: &mut panes::Workspace, app_ops: &mut OpsState, dest: &std::path::Path) {
    let toast = |app_ops: &mut OpsState, msg: String| app_ops.toast = Some((msg, std::time::Instant::now()));
    if ws.active_pane().tab_ref().admin || archive::split(dest).is_some() {
        toast(app_ops, "A picture or text is pasted as a file only in a folder of your own".into());
        return;
    }
    let Some(d) = gfx.dnd.as_mut() else { return };
    let made = match app_ops.pastable {
        Some(vanta_wl::dnd::Pastable::Image) => match d.clipboard_image() {
            Some((bytes, ext)) => fileops::new_with_contents(dest, &format!("Pasted image.{ext}"), &bytes),
            None => Err("the picture did not come through".into()),
        },
        Some(vanta_wl::dnd::Pastable::Text) => match d.clipboard() {
            Some(text) => fileops::new_with_contents(dest, "Pasted text.txt", text.as_bytes()),
            None => Err("the text did not come through".into()),
        },
        None => return,
    };
    let made = made.map_err(|e| format!("Could not paste: {e}"));
    // Marked and put into rename where it shows; undone with Ctrl+Z like a new file.
    let tab = ws.active_pane().tab();
    let action = if tab.path() == dest {
        browser::rename_created(tab, made)
    } else {
        match made {
            Ok(p) => browser::Action::RecordCreated(p),
            Err(e) => browser::Action::Toast(e),
        }
    };
    match action {
        browser::Action::RecordCreated(path) => {
            app_ops.undo.push(fileops::UndoRecord { action: fileops::UndoAction::Copied(vec![path]), displaced: Vec::new(), emptied: Vec::new() });
            app_ops.redo.clear();
        }
        browser::Action::Toast(e) => toast(app_ops, e),
        _ => {}
    }
}

fn link_refusal(sources: &[std::path::PathBuf], dest: &std::path::Path) -> Option<&'static str> {
    if fileops::in_trash(dest) {
        Some("Links cannot be made in the trash")
    } else if archive::split(dest).is_some() {
        Some("Links cannot be made in an archive")
    } else if sources.iter().any(|s| archive::inside(s) || fileops::is_trashed(s)) {
        Some("Cannot link to what is in an archive or the trash")
    } else {
        None
    }
}

/// Human summary for the status bar.
fn describe(rec: &fileops::UndoRecord) -> String {
    use fileops::UndoAction;
    match &rec.action {
        UndoAction::Moved(p) => format!("move of {} item(s)", p.len()),
        UndoAction::Copied(c) => format!("copy of {} item(s)", c.len()),
        UndoAction::Trashed(t) => format!("trashing of {} item(s)", t.len()),
        UndoAction::Restored(r) => format!("restore of {} item(s)", r.len()),
        UndoAction::Renamed { .. } => "rename".to_string(),
        UndoAction::Mode(_) => "permission change".to_string(),
        UndoAction::Attrs(c) => match c.first().map(|c| c.attr) {
            Some(xdg::Attr::Tags) => format!("tags of {} item(s)", c.len()),
            _ => format!("comment on {} item(s)", c.len()),
        },
    }
}

/// Run one undo (or redo) step: reverse the action, then put back anything an overwrite
/// displaced. The displaced restore is submitted second because its target paths are still
/// occupied until the main reversal has run, and the worker is strictly sequential.
fn apply_reversal(app_ops: &mut OpsState, rec: fileops::UndoRecord, dir: Reversal) {
    let verb = if dir == Reversal::Undo { "Undid" } else { "Redid" };
    let what = describe(&rec);

    if let Some(req) = inverse_request(&rec) {
        let id = app_ops.ops.submit(req);
        app_ops.reversing.insert(id, dir);
    }
    if !rec.displaced.is_empty() {
        let id = app_ops.ops.submit(fileops::Request {
            kind: fileops::OpKind::RestoreTrash,
            trash_items: rec.displaced.clone(),
            ..Default::default()
        });
        // The restore is part of the same reversal, but its own inverse is not what we want
        // on the opposite stack, the main action's inverse already covers the round trip.
        app_ops.reversing.insert(id, dir);
    }
    app_ops.toast = Some((format!("{verb} {what}"), std::time::Instant::now()));
}

/// Keeps acting as administrator in step with the tabs: the tabs waiting for the password read
/// their folders once it is given, go back to ordinary tabs when it is not, and the helper goes
/// when no administrator tab is left. Also tells the file operations whether the tab acting is
/// one. True when something changed on screen.
fn admin_tick(ws: &mut panes::Workspace, ops: &mut OpsState, ctx: &egui::Context) -> bool {
    admin::set_wake(ctx);
    let mut changed = false;
    if let Some(folder) = ops.admin_wanted.take() {
        open_admin(ws, folder);
        changed = true;
    }
    if admin::take_ready() {
        for tab in ws.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()).filter(|t| t.admin) {
            tab.reload();
        }
        changed = true;
    }
    if let Some(why) = admin::take_failure() {
        for tab in ws.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()).filter(|t| t.admin) {
            tab.admin = false;
            tab.reload();
        }
        ops.toast = Some((why, std::time::Instant::now()));
        changed = true;
    }
    let any = ws.panes.iter().flat_map(|p| p.tabs.iter()).any(|t| t.admin);
    if !any && admin::ready() {
        admin::stop();
    }
    ops.ops.admin = ws.active_pane().tab().admin;
    changed
}

/// Opens `folder` in a new tab acting as administrator, after polkit has asked for the password.
fn open_admin(ws: &mut panes::Workspace, folder: std::path::PathBuf) {
    let folder = if admin::in_home(&folder) { std::path::PathBuf::from("/") } else { folder };
    let pane = ws.active_pane();
    pane.open_tab(folder);
    let tab = pane.tab();
    tab.admin = true;
    admin::start();
    tab.reload();
}

fn reload_affected(ws: &mut panes::Workspace, affected: &[std::path::PathBuf]) {
    for pane in &mut ws.panes {
        // A disk map reads the folders again that changed under it.
        if let Some(map) = &pane.map {
            for d in affected {
                map.refresh(d);
            }
        }
        // The tab's own folder, or a folder open in its tree, each read once.
        for tab in &mut pane.tabs {
            // Under a tag are files from anywhere.
            if tags::of_place(tab.path()).is_some() {
                tab.reload();
                continue;
            }
            let mut seen = std::collections::HashSet::new();
            for d in affected.iter().filter(|d| seen.insert(*d)) {
                tab.refresh(d);
            }
        }
    }
}

/// The Open with window for these files: every application, the relevant ones shown first.
fn open_with_state(paths: Vec<std::path::PathBuf>) -> OpenWithState {
    let mime = apps::common_mime(&paths).unwrap_or_default();
    // "image" for a JPEG and a PNG together: the half of the type they share.
    let majors: Vec<String> = paths
        .iter()
        .filter_map(|p| apps::mime_for(p))
        .filter_map(|m| m.split('/').next().map(str::to_string))
        .collect();
    let major = majors.first().filter(|m| !m.is_empty() && majors.len() == paths.len() && majors.iter().all(|x| x == *m)).cloned();
    OpenWithState {
        paths,
        search: String::new(),
        apps: apps::all_apps(),
        relevant_only: major.is_some(),
        major,
        mime,
        make_default: false,
        cursor: 0,
    }
}

/// Progress + conflict windows, drawn on top of everything.
/// What the editor asked for this frame, whether it was left with edits unsaved, and the
/// question about them when there is one.
fn editor_after_frame(
    ctx: &egui::Context,
    ws: &mut panes::Workspace,
    app_ops: &mut OpsState,
    event: Option<editor::Event>,
    want_preview: &std::cell::Cell<Option<(std::path::PathBuf, u32)>>,
    theme: &browser::Theme,
) {
    let toast = |app_ops: &mut OpsState, msg: String| app_ops.toast = Some((msg, std::time::Instant::now()));
    match event {
        Some(editor::Event::Failed(why)) => toast(app_ops, why),
        Some(editor::Event::Save) => {
            if let Some(ed) = app_ops.editor.as_mut() {
                if ed.changed_on_disk() {
                    app_ops.editor_prompt = Some(EditorPrompt { ask: EditorAsk::Conflict, moved: false, close: false, leave: false });
                } else {
                    let name = ed.file_name();
                    match ed.save() {
                        Ok(()) => {
                            app_ops.refresh_preview = true;
                            toast(app_ops, format!("Saved {name}"))
                        }
                        Err(e) => toast(app_ops, format!("Could not save {name}: {e}")),
                    }
                }
            }
        }
        Some(editor::Event::Cancel) => match &app_ops.editor {
            Some(ed) if ed.dirty() => app_ops.editor_prompt = Some(EditorPrompt { ask: EditorAsk::Unsaved, moved: false, close: false, leave: true }),
            _ => app_ops.editor = None,
        },
        None => {}
    }

    // The preview moved on (another file, several, none, the pane shut): the editor goes with it,
    // after asking when there are edits.
    if app_ops.editor_prompt.is_none() {
        let wanted = want_preview.take();
        let here = app_ops.editor.as_ref().is_some_and(|ed| wanted.as_ref().is_some_and(|(p, _)| *p == ed.path));
        want_preview.set(wanted);
        match &app_ops.editor {
            Some(ed) if !here && ed.dirty() => app_ops.editor_prompt = Some(EditorPrompt { ask: EditorAsk::Unsaved, moved: true, close: false, leave: true }),
            Some(_) if !here => app_ops.editor = None,
            _ => {}
        }
    }

    let (Some(prompt), Some(ed)) = (app_ops.editor_prompt, app_ops.editor.as_mut()) else {
        app_ops.editor_prompt = None;
        return;
    };
    let name = ed.file_name();
    #[derive(PartialEq)]
    enum Answer {
        First,
        Second,
        Cancel,
    }
    let mut answer = None;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        answer = Some(Answer::Cancel);
    }
    // The editor's text keeps the focus behind the question otherwise, and would take its keys.
    if let Some(f) = ctx.memory(|m| m.focused()) {
        ctx.memory_mut(|m| m.surrender_focus(f));
    }
    egui::Modal::new(egui::Id::new("editor-question")).show(ctx, |ui| {
        let (heading, text, first, second, default) = match prompt.ask {
            EditorAsk::Unsaved => ("Unsaved changes", format!("'{name}' has changes that are not saved."), "Save", "Discard", 0),
            // Neither overwriting nor throwing the edits away is the one to fall into.
            EditorAsk::Conflict => ("Changed on disk", format!("'{name}' was changed by something else since you opened it."), "Overwrite", "Reload", 2),
        };
        ui.heading(heading);
        ui.label(text);
        ui.add_space(8.0);
        let buttons = [Some((egui::RichText::new(first), "")), Some((egui::RichText::new(second), "")), Some((egui::RichText::new("Cancel"), ""))];
        match choice_row(ui, theme, "editor-question", &buttons, default) {
            Some(0) => answer = Some(Answer::First),
            Some(1) => answer = Some(Answer::Second),
            Some(_) => answer = Some(Answer::Cancel),
            None => {}
        }
    });
    let Some(answer) = answer else { return };
    app_ops.editor_prompt = None;
    let settled = match (prompt.ask, answer) {
        (_, Answer::Cancel) => {
            if prompt.moved {
                // Back to the file, so the edits are on screen again.
                let path = ed.path.clone();
                if let (Some(dir), Some(file)) = (path.parent(), path.file_name()) {
                    let tab = ws.active_pane().tab();
                    if tab.path() != dir {
                        tab.navigate(dir.to_path_buf());
                    }
                    tab.pending_reveal = Some(file.to_string_lossy().into_owned());
                }
                ws.preview_open = true;
            }
            false
        }
        (EditorAsk::Unsaved, Answer::First) if ed.changed_on_disk() => {
            app_ops.editor_prompt = Some(EditorPrompt { ask: EditorAsk::Conflict, ..prompt });
            false
        }
        (EditorAsk::Unsaved, Answer::First) | (EditorAsk::Conflict, Answer::First) => match ed.save() {
            Ok(()) => {
                app_ops.toast = Some((format!("Saved {name}"), std::time::Instant::now()));
                app_ops.refresh_preview = true;
                true
            }
            Err(e) => {
                app_ops.toast = Some((format!("Could not save {name}: {e}"), std::time::Instant::now()));
                false
            }
        },
        (EditorAsk::Unsaved, Answer::Second) => true,
        (EditorAsk::Conflict, Answer::Second) => {
            if let Err(e) = ed.reload() {
                app_ops.toast = Some((format!("Could not read {name}: {e}"), std::time::Instant::now()));
            }
            app_ops.refresh_preview = true;
            prompt.leave
        }
    };
    if settled {
        if prompt.leave || prompt.moved || prompt.close {
            app_ops.editor = None;
        }
        if prompt.close {
            app_ops.close_now = true;
        }
    }
    ctx.request_repaint();
}

/// A button for `choice_row`: its text and what hovering it says; `None` is a separator.
type Choice<'a> = Option<(egui::RichText, &'a str)>;

/// A dialog's row of buttons, driven from the keys as the delete question is: Left and Right
/// (Tab, Shift+Tab) choose, Enter or Space picks, and the chosen one is drawn so. `None` in
/// `buttons` is a separator; a button is its text and what hovering it says. Returns the
/// index of the one picked. Escape is the caller's, which knows what cancelling means.
fn choice_row(ui: &mut egui::Ui, theme: &browser::Theme, id: &str, buttons: &[Choice], default: usize) -> Option<usize> {
    let ctx = ui.ctx().clone();
    let key = egui::Id::new(("choice-row", id));
    let real: Vec<usize> = (0..buttons.len()).filter(|&i| buttons[i].is_some()).collect();
    if real.is_empty() {
        return None;
    }
    let at = ctx.data(|d| d.get_temp::<usize>(key)).unwrap_or(default);
    let pos = real.iter().position(|&i| i == at).unwrap_or(0);
    let taken = browser::dialog_tab(&ctx);
    let (left, right, pick) = ctx.input(|i| {
        // Shift as the Tab came with it, not as it is held at the end of the frame.
        let tab = |shift: bool| {
            taken == Some(shift) || i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers, .. } if modifiers.shift == shift))
        };
        (
            i.key_pressed(egui::Key::ArrowLeft) || tab(true),
            i.key_pressed(egui::Key::ArrowRight) || tab(false),
            i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space),
        )
    });
    // egui's own Tab and arrow focus would wander off to whatever lies nearest.
    ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    browser::dialog_owns_keys(&ctx);
    let pos = if right { (pos + 1).min(real.len() - 1) } else if left { pos.saturating_sub(1) } else { pos };
    let at = real[pos];
    ctx.data_mut(|d| d.insert_temp(key, at));
    let mut picked = pick.then_some(at);
    ui.horizontal(|ui| {
        let mut glider = browser::Glider::begin(ui);
        for (i, b) in buttons.iter().enumerate() {
            let Some((text, hover)) = b else {
                ui.separator();
                continue;
            };
            let mut r = browser::choice_button(ui, &mut glider, theme, text.clone(), i == at);
            if !hover.is_empty() {
                r = r.on_hover_text(*hover);
            }
            if r.clicked() {
                picked = Some(i);
            }
        }
        browser::choice_marking(ui, glider, id, theme, browser::animations(ui.ctx()));
    });
    ui.label(egui::RichText::new("Left, Right choose · Enter confirm · Esc cancel").small().color(theme.text.gamma_multiply(0.5)));
    if picked.is_some() {
        ctx.data_mut(|d| d.remove::<usize>(key));
    }
    picked
}

/// What was asked of a drive in the sidebar or the palette. A locked one asks for its
/// passphrase; an unmount moves the tabs on the drive home now and runs on the next turn of the
/// loop (`unmount_next`), once the watches on those folders are gone.
fn drive_request(req: mounting::Request, ws: &mut panes::Workspace, drives: &mut drives::Drives, app_ops: &mut OpsState) {
    let now = std::time::Instant::now();
    if drives.busy().is_some() || app_ops.unmount_next.is_some() {
        app_ops.toast = Some(("Another drive is still being mounted or unmounted".into(), now));
        return;
    }
    match req {
        mounting::Request::Mount(volume) if volume.locked => app_ops.mount_dialog = Some(mounting::dialog::Dialog::unlock(volume)),
        mounting::Request::Mount(volume) => {
            drives.start(mounting::Job::Mount { volume, read_only: false });
        }
        mounting::Request::Unmount { ref mountpoint, ref name, eject, .. } => {
            mounting::leave(ws, mountpoint);
            let verb = if eject { "Ejecting" } else { "Unmounting" };
            app_ops.toast = Some((format!("{verb} {name}..."), now));
            app_ops.unmount_next = Some(req);
        }
    }
}

/// The passphrase or read-only question, when one is up, and what its answer starts.
fn mount_dialog(ctx: &egui::Context, app_ops: &mut OpsState, drives: &mut drives::Drives, theme: &browser::Theme) {
    let Some(d) = app_ops.mount_dialog.as_mut() else { return };
    let working = drives.busy() == Some(d.object());
    match d.show(ctx, theme, working) {
        mounting::dialog::Answer::Waiting => {}
        mounting::dialog::Answer::Cancel => app_ops.mount_dialog = None,
        // The dialog stays up while it unlocks, and closes once the drive is open (`mount_done`).
        mounting::dialog::Answer::Unlock(volume, passphrase) => {
            if !drives.start(mounting::Job::Unlock { volume, passphrase }) {
                d.failed("Another drive is still being mounted or unmounted".into());
            }
        }
        mounting::dialog::Answer::MountReadOnly(volume) => {
            app_ops.mount_dialog = None;
            drives.start(mounting::Job::Mount { volume, read_only: true });
        }
    }
}

/// A disk image that could not be mounted, or was not to be: an .iso can be read as an archive,
/// and opens as one; for another, why is said.
fn open_unmounted(image: &std::path::Path, ws: &mut panes::Workspace, app_ops: &mut OpsState, why: &str) {
    let name = image.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let said = if archive::opens_as_folder(image) {
        ws.active_pane().tab().navigate(image.to_path_buf());
        format!("{name} is open as an archive, not mounted: {why}")
    } else {
        format!("Could not mount {name}: {why}")
    };
    app_ops.toast = Some((said, std::time::Instant::now()));
}

/// A mount, unlock or unmount has ended: open what was mounted in the active tab, keep the
/// passphrase dialog up after a wrong passphrase, offer read-only for a drive Windows left in
/// use, and say the rest in the status bar.
fn mount_done(done: mounting::Done, ws: &mut panes::Workspace, app_ops: &mut OpsState) {
    use mounting::Done;
    let now = std::time::Instant::now();
    let unlocking = matches!(app_ops.mount_dialog, Some(mounting::dialog::Dialog::Unlock { .. }));
    match done {
        Done::Mounted { name, at, read_only } => {
            if unlocking {
                app_ops.mount_dialog = None;
            }
            ws.active_pane().tab().navigate(at);
            if read_only {
                app_ops.toast = Some((format!("{name} is open read-only"), now));
            }
        }
        Done::MountFailed { volume, failure, windows } => {
            if unlocking {
                app_ops.mount_dialog = None;
            }
            if windows {
                app_ops.mount_dialog = Some(mounting::dialog::Dialog::read_only(volume));
            } else if failure.kind != mounting::udisks::Kind::Dismissed {
                app_ops.toast = Some((format!("Could not mount {}: {}", volume.name, failure.message), now));
            }
        }
        Done::UnlockFailed { failure } => match app_ops.mount_dialog.as_mut() {
            // Closing the password prompt polkit showed is only a step back to the dialog.
            Some(d) if unlocking => d.failed(failure.message),
            _ => app_ops.toast = Some((format!("Could not unlock: {}", failure.message), now)),
        },
        Done::Unmounted { name, ejected, note } => {
            let msg = match (note, ejected) {
                (Some(n), _) => format!("{name} is unmounted, but {n}"),
                (None, true) => format!("{name} can be removed"),
                (None, false) => format!("{name} is unmounted"),
            };
            app_ops.toast = Some((msg, now));
        }
        Done::ImageFailed { image, failure } => open_unmounted(&image, ws, app_ops, &failure.message),
        Done::UnmountFailed { name, message } => {
            app_ops.toast = Some((format!("Could not unmount {name}: {message}"), now));
        }
    }
}

fn ops_windows(ctx: &egui::Context, app_ops: &mut OpsState, theme: &browser::Theme) {
    if let Some(mut b) = app_ops.batch_rename.take() {
        match b.show(ctx, theme.accent_text, theme.error) {
            batchrename::Outcome::Open => app_ops.batch_rename = Some(b),
            batchrename::Outcome::Cancelled => {}
            batchrename::Outcome::Done(back, names) => {
                // The whole batch is one undo step, undone the way a move is.
                if !back.is_empty() {
                    app_ops.undo.push(fileops::UndoRecord { action: fileops::UndoAction::Moved(back), displaced: Vec::new(), emptied: Vec::new() });
                    app_ops.redo.clear();
                }
                app_ops.renamed = Some(b.entries.iter().zip(&names).map(|((from, _), name)| from.with_file_name(name)).collect());
            }
        }
    }
    if let Some(mut p) = app_ops.properties.take() {
        let (open, wants) = p.show(ctx, theme.accent_text, theme.error);
        if open {
            app_ops.properties = Some(p);
        }
        match wants {
            props::Wants::OpenWith(path) => {
                let mut ow = open_with_state(vec![path]);
                ow.make_default = true;
                app_ops.open_with = Some(ow);
            }
            // Through the file operations, so it is undone like everything else.
            props::Wants::SetMode(path, mode) => {
                app_ops.ops.submit(fileops::Request { kind: fileops::OpKind::SetMode, modes: vec![(path, mode)], ..Default::default() });
            }
            props::Wants::Tags(paths) => app_ops.tags = Some(tags::Window::new(paths)),
            props::Wants::SetAttr(change) => {
                app_ops.ops.submit(fileops::Request { kind: fileops::OpKind::SetAttr, attrs: vec![change], ..Default::default() });
            }
            props::Wants::Nothing => {}
        }
    }
    if let Some(mut w) = app_ops.tags.take() {
        match w.show(ctx, theme) {
            tags::Outcome::Open => app_ops.tags = Some(w),
            tags::Outcome::Save(attrs) if !attrs.is_empty() => {
                app_ops.ops.submit(fileops::Request { kind: fileops::OpKind::SetAttr, attrs, ..Default::default() });
            }
            tags::Outcome::Save(_) | tags::Outcome::Cancel => {}
        }
    }
    if let Some(mut w) = app_ops.convert.take() {
        match w.show(ctx, theme) {
            convert::Outcome::Open => app_ops.convert = Some(w),
            convert::Outcome::Cancel => {}
            convert::Outcome::Convert(sources, how) => {
                app_ops.ops.submit(fileops::Request { kind: fileops::OpKind::Convert, sources, convert: Some(how), ..Default::default() });
            }
        }
    }
    if let Some((sources, dest, pos)) = app_ops.drop_menu.clone() {
        let mut close = false;
        egui::Area::new(egui::Id::new("drop_menu_popup"))
            .fixed_pos(pos)
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    if ui.button("Copy here").clicked() {
                        app_ops.ops.submit(fileops::Request::new(fileops::OpKind::Copy, sources.clone(), Some(dest.clone())));
                        close = true;
                    }
                    if ui.button("Move here").clicked() {
                        app_ops.ops.submit(fileops::Request::new(fileops::OpKind::Move, sources.clone(), Some(dest.clone())));
                        close = true;
                    }
                    if link_refusal(&sources, &dest).is_none() && ui.button("Link here").on_hover_text("A symbolic link to each").clicked() {
                        app_ops.ops.submit(fileops::Request::new(fileops::OpKind::Link, sources.clone(), Some(dest.clone())));
                        close = true;
                    }
                    ui.separator();
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        
        if close || (ctx.input(|i| i.pointer.any_pressed()) && !ctx.egui_wants_pointer_input()) || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            app_ops.drop_menu = None;
        }
    }

    if !app_ops.active.is_empty() {
        egui::Window::new("File operations")
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -36.0))
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .show(ctx, |ui| {
                let mut cancel: Option<u64> = None;
                let mut dismiss: Option<u64> = None;
                let mut pause: Option<(u64, bool)> = None;
                let mut as_admin: Option<(u64, std::path::PathBuf)> = None;
                for op in &app_ops.active {
                    ui.horizontal(|ui| match &op.error {
                        Some(e) if op.finished => {
                            // Amber, as it has always been on a dark theme; on a light one egui's
                            // warning color, which the palette's look has made readable there.
                            let warn = if ui.visuals().dark_mode { egui::Color32::from_rgb(240, 200, 90) } else { ui.visuals().warn_fg_color };
                            ui.colored_label(warn, e);
                            if ui.small_button("Dismiss").clicked() {
                                dismiss = Some(op.id);
                            }
                        }
                        Some(e) => {
                            ui.colored_label(
                                theme.error,
                                format!("{} failed: {e}", op.kind.label()),
                            );
                            if let Some(folder) = op.folder.as_ref().filter(|_| admin::denied(e) && !app_ops.ops.admin) {
                                if ui.small_button("Open as administrator").on_hover_text("This folder in a new tab acting as root, to do it there").clicked() {
                                    as_admin = Some((op.id, folder.clone()));
                                }
                            }
                            if ui.small_button("Dismiss").clicked() {
                                dismiss = Some(op.id);
                            }
                        }
                        None if op.queued => {
                            let what = if op.total_items > 1 { format!("{}, {} items", op.kind.label(), op.total_items) } else { op.kind.label().to_string() };
                            ui.label(egui::RichText::new(format!("{what}: waiting")).color(theme.text.gamma_multiply(0.6)));
                            if ui.small_button("Cancel").clicked() {
                                cancel = Some(op.id);
                            }
                        }
                        None => {
                            ui.label(format!("{}...", op.kind.label()));
                            let frac = if op.total_bytes > 0 {
                                op.bytes_done as f32 / op.total_bytes as f32
                            } else if op.total_items > 0 {
                                op.items_done as f32 / op.total_items as f32
                            } else {
                                0.0
                            };
                            ui.add(
                                egui::ProgressBar::new(frac)
                                    .desired_width(180.0)
                                    .fill(theme.accent)
                                    .show_percentage(),
                            );
                            if matches!(op.kind, fileops::OpKind::Copy | fileops::OpKind::Move) && ui.small_button(if op.paused { "Resume" } else { "Pause" }).clicked() {
                                pause = Some((op.id, !op.paused));
                            }
                            if ui.small_button("Cancel").clicked() {
                                cancel = Some(op.id);
                            }
                        }
                    });
                    let summary = op.summary();
                    if op.error.is_none() && !op.queued && !summary.is_empty() {
                        ui.label(egui::RichText::new(summary).small().color(theme.text.gamma_multiply(0.75)));
                    }
                    if !op.current.is_empty() && op.error.is_none() {
                        ui.label(
                            egui::RichText::new(&op.current)
                                .small()
                                .color(theme.text.gamma_multiply(0.6)),
                        );
                    }
                }
                if let Some(id) = cancel {
                    // A paused copy is let go first, so it can see the cancel and stop.
                    app_ops.ops.pause(id, false);
                    app_ops.ops.cancel(id);
                }
                if let Some((id, on)) = pause {
                    app_ops.ops.pause(id, on);
                    if let Some(op) = app_ops.active.iter_mut().find(|o| o.id == id) {
                        op.paused = on;
                    }
                }
                if let Some(id) = dismiss {
                    app_ops.active.retain(|o| o.id != id);
                }
                if let Some((id, folder)) = as_admin {
                    app_ops.active.retain(|o| o.id != id);
                    app_ops.admin_wanted = Some(folder);
                }
            });
    }

    // Conflict prompt: the worker is blocked until it gets an answer, so this window keeps
    // Permanent deletion is the only thing no undo can reverse, so it is the only operation
    // that asks first. A real Modal, not a Window: the backdrop blocks the pointer, and
    // `modal_open` above blocks the keyboard, so the pane behind cannot act on the same keys.
    if let Some((what, mut delete_selected)) = app_ops.pending_delete.take() {
        // Read the keys BEFORE drawing, so a button cannot also consume them.
        browser::dialog_owns_keys(ctx);
        let tab = browser::dialog_tab(ctx).is_some();
        let (left, right, activate, escape) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowLeft) || tab,
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if left || right {
            delete_selected = !delete_selected;
        }

        let mut decision: Option<bool> = None;
        if escape {
            decision = Some(false);
        } else if activate {
            decision = Some(delete_selected);
        }

        egui::Modal::new(egui::Id::new("confirm-delete")).show(ctx, |ui| {
            let (heading, question, verb) = match &what {
                Confirm::Delete(paths) => {
                    let target = match paths.len() {
                        1 => paths[0]
                            .file_name()
                            .map(|n| format!("'{}'", n.to_string_lossy()))
                            .unwrap_or_else(|| "1 item".into()),
                        n => format!("{n} items"),
                    };
                    ("Delete permanently?", format!("Permanently delete {target}?"), "Delete")
                }
                Confirm::EmptyTrash => (
                    "Empty the trash?",
                    "Permanently delete everything in the trash, on every drive?".to_string(),
                    "Empty",
                ),
            };
            ui.heading(heading);
            ui.add_space(4.0);
            ui.label(question);
            ui.label(egui::RichText::new("This cannot be undone.").color(theme.error));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                // The keyboard selection is drawn, not just held: a dialog you can drive with
                // Enter has to show what Enter would do.
                let mut glider = browser::Glider::begin(ui);
                let mut button = |ui: &mut egui::Ui, text: egui::RichText, selected: bool| browser::choice_button(ui, &mut glider, theme, text, selected).clicked();
                if button(
                    ui,
                    egui::RichText::new(verb).color(theme.error),
                    delete_selected,
                ) {
                    decision = Some(true);
                }
                if button(ui, egui::RichText::new("Cancel"), !delete_selected) {
                    decision = Some(false);
                }
                browser::choice_marking(ui, glider, "delete", theme, browser::animations(ui.ctx()));
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("Left, Right choose · Enter confirm · Esc cancel")
                        .small()
                        .color(theme.text.gamma_multiply(0.5)),
                );
            });
        });

        match decision {
            Some(true) => match what {
                Confirm::Delete(paths) => {
                    app_ops.ops.submit(fileops::Request::new(fileops::OpKind::Delete, paths, None));
                }
                Confirm::EmptyTrash => {
                    app_ops.ops.submit(fileops::Request::new(fileops::OpKind::EmptyTrash, Vec::new(), None));
                }
            },
            Some(false) => {}
            // No answer yet: put it back, carrying the keyboard selection to the next frame.
            None => app_ops.pending_delete = Some((what, delete_selected)),
        }
    }

    // appearing until one of the buttons is pressed.
    let mut answer: Option<fileops::ConflictAnswer> = None;
    if let Some((_, name, folders, more, _)) = &app_ops.pending_conflict {
        let (name, folders) = (name.clone(), *folders);
        egui::Window::new("File exists")
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(format!("'{name}' already exists in the destination."));
                ui.add_space(8.0);
                use fileops::ConflictAnswer as A;
                let t = egui::RichText::new;
                let mut row: Vec<(Choice, Option<A>)> = Vec::new();
                if folders {
                    row.push((Some((t("Merge"), "Put the contents in the folder that is there; a file in both is asked about")), Some(A::Merge)));
                }
                row.push((Some((t(if folders { "Replace" } else { "Overwrite" }), "What is there goes to the trash first")), Some(A::Overwrite)));
                row.push((Some((t("Skip"), "")), Some(A::Skip)));
                row.push((Some((t("Keep both"), "The new one is written as 'name (1)'; the existing one is untouched")), Some(A::Rename)));
                // An answer for all only when more may follow: several items, or a folder whose
                // contents may conflict too.
                if *more {
                    row.push((None, None));
                    if folders {
                        row.push((Some((t("Merge all"), "Every folder that is there already")), Some(A::MergeAll)));
                    }
                    row.push((Some((t(if folders { "Replace all" } else { "Overwrite all" }), "")), Some(A::OverwriteAll)));
                    row.push((Some((t("Skip all"), "")), Some(A::SkipAll)));
                    row.push((Some((t("Keep both, all"), "")), Some(A::RenameAll)));
                }
                row.push((None, None));
                row.push((Some((t("Cancel").color(theme.error), "")), Some(A::Cancel)));
                let buttons: Vec<_> = row.iter().map(|r| r.0.clone()).collect();
                // Skip is the one that changes nothing.
                let skip = row.iter().position(|r| matches!(r.1, Some(A::Skip))).unwrap_or(0);
                if let Some(i) = choice_row(ui, theme, "conflict", &buttons, skip) {
                    answer = row[i].1;
                }
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            answer = Some(fileops::ConflictAnswer::Cancel);
        }
    }
    if let Some(a) = answer {
        if let Some((.., reply)) = app_ops.pending_conflict.take() {
            let _ = reply.send(a);
        }
    }

    // One item of a copy or move failed; the rest wait for the answer.
    let mut answer: Option<fileops::ErrorAnswer> = None;
    let mut admin_from_error: Option<std::path::PathBuf> = None;
    if let Some((id, name, error, _)) = &app_ops.pending_error {
        let moving = app_ops.active.iter().any(|o| o.id == *id && o.kind == fileops::OpKind::Move);
        egui::Window::new(if moving { "Could not move" } else { "Could not copy" })
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(format!("'{name}'"));
                ui.colored_label(theme.error, error);
                ui.add_space(8.0);
                use fileops::ErrorAnswer as A;
                let t = egui::RichText::new;
                let mut row = vec![
                    (Some((t("Try again"), "")), Some(A::Retry)),
                    (Some((t("Skip"), "")), Some(A::Skip)),
                    (Some((t("Skip all"), "Leave out every item that fails from here on")), Some(A::SkipAll)),
                    (None, None),
                    (Some((t("Stop").color(theme.error), "What is done so far stays, and undo can reverse it")), Some(A::Cancel)),
                ];
                // Missing rights: stop here and do it in a tab acting as administrator.
                let folder = app_ops.ops.folder_of(*id).filter(|_| admin::denied(error) && !app_ops.ops.admin);
                if folder.is_some() {
                    row.insert(3, (Some((t("Open as administrator"), "Stop here and open the folder in a new tab acting as root")), Some(A::Cancel)));
                }
                let buttons: Vec<_> = row.iter().map(|r| r.0.clone()).collect();
                if let Some(i) = choice_row(ui, theme, "op-error", &buttons, 0) {
                    answer = row[i].1;
                    if folder.is_some() && i == 3 {
                        admin_from_error = folder;
                    }
                }
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            answer = Some(fileops::ErrorAnswer::Cancel);
        }
    }
    if let Some(a) = answer {
        if let Some((.., reply)) = app_ops.pending_error.take() {
            let _ = reply.send(a);
        }
    }
    if admin_from_error.is_some() {
        app_ops.admin_wanted = admin_from_error;
    }

    if let Some(mut ow) = app_ops.open_with.take() {
        let OpenWithState { paths, search, apps, relevant_only, major, mime, make_default, cursor } = &mut ow;
        let mut keep = true;
        let mut launched = false;
        // The keys: Up and Down through the applications shown, Enter opens in the one
        // marked, Ctrl+D ticks "Set as default", Escape closes. Taken before the search field,
        // which would lose its focus to Enter.
        let (down, up, enter, escape, ctrl_d) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::D),
            )
        });
        if escape {
            keep = false;
        }
        if ctrl_d && !mime.is_empty() && mime.as_str() != apps::UNKNOWN {
            *make_default = !*make_default;
        }
        egui::Window::new("Open with...")
            .collapsible(false)
            .resizable(true)
            .open(&mut keep)
            .show(ctx, |ui| {
                let mut searched = false;
                ui.horizontal(|ui| {
                    ui.label("Search:");
                    let resp = ui.text_edit_singleline(search);
                    if resp.changed() {
                        *cursor = 0;
                        searched = true;
                    }
                    resp.request_focus();
                });
                if let Some(m) = &major {
                    let label = match m.as_str() {
                        "image" => "Show only image applications",
                        "video" => "Show only video applications",
                        "audio" => "Show only audio applications",
                        "text" => "Show only text editors",
                        _ => "Show only related applications",
                    };
                    ui.checkbox(relevant_only, label);
                }
                // Writes mimeapps.list via xdg-mime, so a plain double-click (xdg-open) follows the
                // choice from now on, here and everywhere else. By type, which is what the system
                // goes by, so the type is named: the choice holds for every file of it.
                if mime.is_empty() {
                    *make_default = false;
                    ui.add_enabled(false, egui::Checkbox::new(make_default, "Set as default (the files are of different types)"));
                } else if mime.as_str() == apps::UNKNOWN {
                    *make_default = false;
                    ui.add_enabled(false, egui::Checkbox::new(make_default, "Set as default (the file's type is unknown)"));
                } else {
                    ui.checkbox(make_default, format!("Set as default for this file type ({mime})"));
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(400.0)
                    .show(ui, |ui| {
                        let q = search.to_lowercase();
                        let shown: Vec<&apps::AppEntry> = apps
                            .iter()
                            .filter(|app| q.is_empty() || app.name.to_lowercase().contains(&q))
                            .filter(|app| !*relevant_only || major.as_ref().is_none_or(|m| app.mimes.iter().any(|mime| mime.starts_with(m))))
                            .collect();
                        if !shown.is_empty() {
                            if down {
                                *cursor = (*cursor + 1).min(shown.len() - 1);
                            } else if up {
                                *cursor = cursor.saturating_sub(1);
                            }
                            *cursor = (*cursor).min(shown.len() - 1);
                        }
                        // The marking glides with the arrows; typing a search puts it in place.
                        let mut glider = browser::Glider::begin(ui);
                        for (i, app) in shown.into_iter().enumerate() {
                            let here = i == *cursor;
                            let name = egui::RichText::new(&app.name);
                            let name = if here { name.color(ui.visuals().selection.stroke.color) } else { name };
                            let resp = ui.add(egui::Button::new(name).fill(egui::Color32::TRANSPARENT));
                            glider.button(ui, &resp);
                            if here {
                                glider.chosen(resp.rect);
                            }
                            if here && (up || down) {
                                resp.scroll_to_me(None);
                            }
                            if resp.clicked() || (i == *cursor && enter) {
                                if *make_default {
                                    apps::set_default(app, &paths[0]);
                                }
                                for p in paths.iter() {
                                    recent::log(p);
                                }
                                apps::launch_many(app, paths);
                                launched = true;
                            }
                        }
                        let radius = ui.visuals().widgets.inactive.corner_radius.nw as f32;
                        glider.finish(ui, egui::Id::new("open-with-glide"), browser::animations(ui.ctx()), searched, radius, ui.visuals().selection.bg_fill);
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        launched = true; // reusing to close dialog
                    }
                    ui.label(egui::RichText::new("Up, Down choose · Enter open · Ctrl+D default · Esc cancel").small().color(theme.text.gamma_multiply(0.5)));
                });
            });
        if keep && !launched {
            app_ops.open_with = Some(ow);
        }
    }
}

/// What `--help` prints.
fn usage() -> String {
    format!(
        "Vanta Explorer {}: a file manager for Hyprland with true HDR previews.

usage: vantaexplorer                  open the last session's tabs
       vantaexplorer <folder>         open a folder, in a window of its own
       vantaexplorer <file>           open its folder with the file marked
       vantaexplorer --here           open the folder the shell in the active terminal is in
                                      (the home folder when the window in front is no terminal)
       vantaexplorer ctl <command>    tell the window used last what to show (below)
       vantaexplorer --choose         be a file chooser: a request as JSON on standard input
       vantaexplorer --help

To open Explorer where your terminal is, bind --here to a key in hyprland.lua:

  hl.bind(mainMod .. \" + SHIFT + E\", hl.dsp.exec_cmd(\"vantaexplorer --here\"))

From scripts, keys and other programs:

  vantaexplorer ctl reveal <path>          show a file or folder in its own folder, marked
  vantaexplorer ctl open [--tab] <folder>  go to a folder, with --tab in a new tab
  vantaexplorer ctl select <path>...       mark these in the folder shown

The first two start Explorer when no window is open.

For diagnosis, without a window:
  --probe              Vulkan surface formats and which one was chosen
  --doc-probe <file>   how a document or SVG decodes, and how long it takes
  --apps-probe <file>  which applications are offered for a file

Settings are in ~/.config/vanta/explorer.jsonc and explorer.local.jsonc. F1 in the window
lists the keys.",
        env!("CARGO_PKG_VERSION")
    )
}

fn args_probe(args: &[String], flag: &str) -> Option<usize> {
    args.iter().position(|a| a == flag)
}

fn wayland_handles(window: &Window) -> Result<(*mut std::ffi::c_void, *mut std::ffi::c_void)> {
    let display = match window.display_handle()?.as_raw() {
        RawDisplayHandle::Wayland(d) => d.display.as_ptr(),
        other => return Err(anyhow!("vantaexplorer requires Wayland, got {other:?}")),
    };
    let surface = match window.window_handle()?.as_raw() {
        RawWindowHandle::Wayland(w) => w.surface.as_ptr(),
        other => return Err(anyhow!("vantaexplorer requires a Wayland surface, got {other:?}")),
    };
    Ok((display, surface))
}

#[cfg(test)]
mod choice_tests {
    /// A key pressed and let go, with the modifiers held for it.
    fn tap(k: egui::Key, shift: bool) -> Vec<egui::Event> {
        let modifiers = if shift { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
        vec![
            egui::Event::ModifiersChanged(modifiers),
            egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers },
            egui::Event::Key { key: k, physical_key: None, pressed: false, repeat: false, modifiers },
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
        ]
    }

    /// The row in a window, as the conflict question draws it, steered by the keys.
    #[test]
    fn the_keys_move_through_a_row_of_buttons() {
        let ctx = egui::Context::default();
        let theme = super::browser::Theme::from_config(&super::config::Config::default());
        let buttons: Vec<super::Choice> = vec![Some((egui::RichText::new("A"), "")), None, Some((egui::RichText::new("B"), "")), Some((egui::RichText::new("C"), ""))];
        let frame = |events: Vec<egui::Event>| {
            let mut picked = None;
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                egui::Window::new("q").show(ui.ctx(), |ui| {
                    picked = super::choice_row(ui, &theme, "test", &buttons, 2);
                });
            });
            out.textures_delta.clear();
            picked
        };
        use egui::Key::*;
        assert_eq!(frame(vec![]), None);
        // Right from B is C, and no further; the separator is passed over on the way back.
        assert_eq!(frame(tap(ArrowRight, false)), None);
        assert_eq!(frame(tap(ArrowRight, false)), None);
        assert_eq!(frame(tap(Enter, false)), Some(3));
        // A new question starts on its default again.
        assert_eq!(frame(tap(ArrowLeft, false)), None);
        assert_eq!(frame(tap(Enter, false)), Some(0));
        assert_eq!(frame(tap(Tab, false)), None);
        assert_eq!(frame(tap(Tab, true)), None);
        assert_eq!(frame(tap(Space, false)), Some(2));
    }
}

#[cfg(test)]
mod op_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn speed_and_time_left_come_from_the_progress() {
        let mut op = OpUi::new(1, fileops::OpKind::Copy, 3);
        op.queued = false;
        op.total_bytes = 1000 << 20;
        let t0 = Instant::now();
        op.progress(0, t0);
        op.progress(100 << 20, t0 + Duration::from_secs(1));
        assert!((op.rate - (100 << 20) as f64).abs() < 1.0);
        assert_eq!(op.summary(), "100.0 MiB of 1000.0 MiB · 100.0 MiB/s · 9 s left");
        // A reading too soon after the last does not move the speed.
        op.progress(110 << 20, t0 + Duration::from_millis(1100));
        assert!((op.rate - (100 << 20) as f64).abs() < 1.0);
        op.paused = true;
        assert!(op.summary().ends_with("paused"));
    }

    #[test]
    fn time_left_reads_naturally() {
        assert_eq!(time_left(0.2), "1 s left");
        assert_eq!(time_left(42.0), "42 s left");
        assert_eq!(time_left(61.0), "2 min left");
        assert_eq!(time_left(4320.0), "1 h 12 min left");
    }
}
