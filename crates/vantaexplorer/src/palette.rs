//! Ctrl+Shift+P: every command by name. A command chosen here is run by pressing its key on
//! the next frame, so it does exactly what the key does, with nothing to keep in step.

use egui::{Key, Modifiers};

/// What the palette presses to run a command.
#[derive(Clone)]
pub enum Fire {
    Key(Key, Modifiers),
    /// Ctrl+C, X, V reach the app as these events, not as keys (see browser::handle_shortcuts).
    Copy,
    Cut,
    Paste,
    /// Ctrl+Alt+C, which main.rs sees before egui does.
    CopyPath,
    /// Split the pane you are in, however many there are, as the buttons do. F3 splits only
    /// a single pane; with more, it closes the one you are in.
    Split(crate::panes::SplitDir),
    /// Opens a second list in the palette (`Step`).
    Step(Step),
    /// Copies or moves the marked entries to another pane: straight away when there is only
    /// one other pane, or through a second list to choose which pane when there are several.
    Transfer { copy: bool },
    /// Gives this folder's manually dragged column widths back to automatic or default sizing.
    ResetColumnWidths,
    /// One of the right-click menu's actions, done by main.rs as it is picked.
    Menu(Menu),
    /// Changes what is marked, done by main.rs as it is picked.
    Select(Select),
    /// Switches the HDR preview between HDR and SDR (tone mapped), done by main.rs as it is
    /// picked: its key, H, works only with the keys in the preview.
    PreviewSdr,
}

/// Ways to mark entries in one go, besides Select all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Select {
    /// Everything shown of the same type as the entry at the cursor: folders for a folder,
    /// otherwise the same extension.
    SameType,
    /// Everything shown that is not marked, and nothing that is.
    Invert,
}

/// A second list, for commands that need one more choice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    SortBy,
    SortByReverse,
    OpenWith,
    CompressTo,
    AddToSidebar,
    ClosedTabs,
    FilterType,
    Columns,
    MoveTabTo,
    CopyToPane,
    MoveToPane,
    FolderView,
    /// "New file": an empty one, or a copy of a template.
    NewFile,
    /// The query is a pattern, and the one row marks what matches it.
    SelectMatching,
    /// The drives that are not mounted: the one picked is mounted (or unlocked) and opened.
    MountDrive,
}

impl Step {
    fn title(self) -> &'static str {
        match self {
            Step::SortBy => "Sort by",
            Step::SortByReverse => "Sort by (reverse)",
            Step::OpenWith => "Open with",
            Step::CompressTo => "Compress to",
            Step::AddToSidebar => "Add to the sidebar",
            Step::ClosedTabs => "Reopen a closed tab",
            Step::FilterType => "Show only",
            Step::Columns => "Columns",
            Step::MoveTabTo => "Move tab to",
            Step::CopyToPane => "Copy to pane",
            Step::MoveToPane => "Move to pane",
            Step::FolderView => "Folder view",
            Step::NewFile => "New file",
            Step::SelectMatching => "Select matching",
            Step::MountDrive => "Mount drive",
        }
    }
}

/// Which per-folder view setting was picked from `Step::FolderView`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FolderViewPick {
    Subfolders,
    Default,
    Forget,
}

/// The right-click menu's actions that have no key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Menu {
    ExtractHere,
    ExtractToFolder,
    NewFile,
    Restore,
    EmptyTrash,
    /// This folder, or the one marked, in a new tab acting as administrator.
    OpenAdmin,
    /// The search bar, searching inside the files of this folder and its subfolders.
    SearchContents,
    /// Show in Groups, on or off.
    Groups,
    Tags,
    SaveSearch,
    /// The pictures marked, in another format.
    Convert,
    /// The disk image marked, as a drive.
    MountImage,
    /// What is marked, in Vanta Viewer.
    View,
    /// The one marked, on every screen through Vanta Paper.
    Wallpaper,
}

/// A setting a command turns on and off, shown with a check mark when it is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Check {
    No,
    Hidden,
    Preview,
    Sidebar,
    List,
    Grid,
    Tree,
    Map,
    /// The HDR preview shown as SDR.
    Sdr,
    /// Shown in groups.
    Groups,
}

/// The formats "Compress to" offers, as the menu does.
pub const COMPRESS_FORMATS: &[&str] = &["tar.zst", "tar.gz", "zip", "7z"];

/// When a command makes sense; otherwise it is shown grayed out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum When {
    Always,
    /// Not the tree or the disk map (Show in groups).
    NotTree,
    /// Something is marked.
    Marked,
    /// Exactly one thing is marked.
    One,
    /// There are files on the clipboard.
    Clipboard,
    /// There is more than one pane.
    Panes,
    /// This pane has more than one tab.
    Tabs,
    /// The active tab can leave its spot (another pane exists, or another tab in this pane).
    MovableTab,
    Undo,
    Redo,
    /// Only files are marked, none of them in the trash.
    Files,
    /// Exactly one folder (or archive that opens as one) is marked.
    Folder,
    /// One archive is marked.
    Archive,
    /// A tab has been closed in this pane.
    Closed,
    /// Something in the trash is marked.
    Trashed,
    /// Something is marked and another pane exists to copy it to.
    CopyToPane,
    /// Something outside the trash is marked and another pane exists to move it to.
    MoveToPane,
    /// Column widths in this folder can be reset back to automatic or default.
    CustomWidths,
    /// Per-folder views are enabled and this folder is not the trash.
    FolderView,
    /// The preview shows an HDR picture or video.
    HdrPreview,
    /// There is a drive that is not mounted.
    Unmounted,
    /// Something is marked that tags can be put on.
    Taggable,
    /// Pictures are marked, and nothing else.
    Pictures,
    /// A disk image is marked.
    Image,
    /// Pictures Vanta Viewer opens are marked.
    Viewable,
    /// One picture or video Vanta Paper can put up is marked.
    Wallpaper,
    /// The subfolders are being searched for something.
    Searching,
}

pub struct Command {
    pub label: &'static str,
    /// As F1 writes it.
    pub keys: &'static str,
    pub fire: Fire,
    pub when: When,
    pub check: Check,
}

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
const CTRL_SHIFT: Modifiers = Modifiers { ctrl: true, command: true, shift: true, ..Modifiers::NONE };
const ALT: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;

const fn cmd(label: &'static str, keys: &'static str, fire: Fire, when: When) -> Command {
    Command { label, keys, fire, when, check: Check::No }
}

/// A command that turns a setting on and off.
const fn toggle(label: &'static str, keys: &'static str, fire: Fire, check: Check) -> Command {
    Command { label, keys, fire, when: When::Always, check }
}

const fn key(k: Key, m: Modifiers) -> Fire {
    Fire::Key(k, m)
}

pub const COMMANDS: &[Command] = &[
    cmd("Open", "Enter", key(Key::Enter, NONE), When::Marked),
    cmd("Open in new tab", "Ctrl+Enter", key(Key::Enter, CTRL), When::Folder),
    cmd("Parent folder", "Alt+Up", key(Key::ArrowUp, ALT), When::Always),
    cmd("Back", "Alt+Left", key(Key::ArrowLeft, ALT), When::Always),
    cmd("Forward", "Alt+Right", key(Key::ArrowRight, ALT), When::Always),
    cmd("Home folder", "Alt+Home", key(Key::Home, ALT), When::Always),
    cmd("Type a path", "Ctrl+L", key(Key::L, CTRL), When::Always),
    cmd("Reload", "F5", key(Key::F5, NONE), When::Always),
    cmd("Sort by...", "", Fire::Step(Step::SortBy), When::Always),
    cmd("Sort by (reverse)...", "", Fire::Step(Step::SortByReverse), When::Always),
    cmd("Columns...", "", Fire::Step(Step::Columns), When::Always),
    cmd("Reset column widths", "", Fire::ResetColumnWidths, When::CustomWidths),
    cmd("Search the subfolders too", "Ctrl+F", key(Key::F, CTRL), When::Always),
    cmd("Filter by type...", "", Fire::Step(Step::FilterType), When::Always),
    cmd("Folder view...", "", Fire::Step(Step::FolderView), When::FolderView),
    cmd("Copy", "Ctrl+C", Fire::Copy, When::Marked),
    cmd("Cut", "Ctrl+X", Fire::Cut, When::Marked),
    cmd("Paste", "Ctrl+V", Fire::Paste, When::Clipboard),
    cmd("Paste as link", "Ctrl+Shift+V", key(Key::V, CTRL_SHIFT), When::Clipboard),
    cmd("Copy to...", "", Fire::Transfer { copy: true }, When::CopyToPane),
    cmd("Move to...", "", Fire::Transfer { copy: false }, When::MoveToPane),
    cmd("Copy the path as text", "Ctrl+Alt+C", Fire::CopyPath, When::Marked),
    cmd("Select all", "Ctrl+A", key(Key::A, CTRL), When::Always),
    cmd("Select matching...", "", Fire::Step(Step::SelectMatching), When::Always),
    cmd("Select the same type", "", Fire::Select(Select::SameType), When::Marked),
    cmd("Invert selection", "", Fire::Select(Select::Invert), When::Always),
    cmd("Mark or unmark", "Ctrl+Space", key(Key::Space, CTRL), When::Always),
    cmd("Rename", "F2", key(Key::F2, NONE), When::Marked),
    cmd("New folder", "Ctrl+Shift+N", key(Key::N, CTRL_SHIFT), When::Always),
    cmd("Move to the trash", "Delete", key(Key::Delete, NONE), When::Marked),
    cmd("Delete for good", "Shift+Delete", key(Key::Delete, SHIFT), When::Marked),
    cmd("Open with...", "", Fire::Step(Step::OpenWith), When::Files),
    cmd("Compress to...", "", Fire::Step(Step::CompressTo), When::Marked),
    cmd("Convert to...", "", Fire::Menu(Menu::Convert), When::Pictures),
    cmd("Mount disk image", "", Fire::Menu(Menu::MountImage), When::Image),
    cmd("Extract here", "", Fire::Menu(Menu::ExtractHere), When::Archive),
    cmd("Extract to a new folder", "", Fire::Menu(Menu::ExtractToFolder), When::Archive),
    cmd("New file", "", Fire::Menu(Menu::NewFile), When::Always),
    cmd("Open as administrator", "Ctrl+Alt+T", Fire::Menu(Menu::OpenAdmin), When::Always),
    cmd("Search in files...", "", Fire::Menu(Menu::SearchContents), When::Always),
    cmd("Restore from the trash", "", Fire::Menu(Menu::Restore), When::Trashed),
    cmd("Empty the trash", "", Fire::Menu(Menu::EmptyTrash), When::Always),
    cmd("Add to the sidebar...", "", Fire::Step(Step::AddToSidebar), When::Always),
    cmd("Mount drive...", "", Fire::Step(Step::MountDrive), When::Unmounted),
    cmd("Undo", "Ctrl+Z", key(Key::Z, CTRL), When::Undo),
    cmd("Redo", "Ctrl+Y", key(Key::Y, CTRL), When::Redo),
    cmd("Tags...", "", Fire::Menu(Menu::Tags), When::Taggable),
    cmd("Open in Vanta Viewer", "", Fire::Menu(Menu::View), When::Viewable),
    cmd("Set as wallpaper", "", Fire::Menu(Menu::Wallpaper), When::Wallpaper),
    cmd("Save search", "", Fire::Menu(Menu::SaveSearch), When::Searching),
    cmd("Properties", "Alt+Enter", key(Key::Enter, ALT), When::Always),
    cmd("Menu", "F10", key(Key::F10, NONE), When::Always),
    cmd("Edit the text file in the preview", "Ctrl+E", key(Key::E, CTRL), When::One),
    toggle("Show or hide the preview", "Space", key(Key::Space, NONE), Check::Preview),
    toggle("Show hidden files", "Ctrl+H", key(Key::H, CTRL), Check::Hidden),
    Command { label: "Show the HDR preview as SDR (tone mapped)", keys: "H", fire: Fire::PreviewSdr, when: When::HdrPreview, check: Check::Sdr },
    toggle("List view", "Ctrl+1", key(Key::Num1, CTRL), Check::List),
    toggle("Grid view", "Ctrl+2", key(Key::Num2, CTRL), Check::Grid),
    toggle("Tree view", "Ctrl+3", key(Key::Num3, CTRL), Check::Tree),
    toggle("Disk map", "Ctrl+4", key(Key::Num4, CTRL), Check::Map),
    Command { label: "Show in groups", keys: "", fire: Fire::Menu(Menu::Groups), when: When::NotTree, check: Check::Groups },
    cmd("Bigger", "Ctrl+Plus", key(Key::Plus, CTRL), When::Always),
    cmd("Smaller", "Ctrl+Minus", key(Key::Minus, CTRL), When::Always),
    cmd("Default size", "Ctrl+0", key(Key::Num0, CTRL), When::Always),
    toggle("Show or hide the sidebar", "F9", key(Key::F9, NONE), Check::Sidebar),
    cmd("New tab", "Ctrl+T", key(Key::T, CTRL), When::Always),
    cmd("Close tab", "Ctrl+W", key(Key::W, CTRL), When::Always),
    cmd("Reopen the last closed tab", "Ctrl+Shift+T", key(Key::T, CTRL_SHIFT), When::Closed),
    cmd("Reopen a closed tab...", "", Fire::Step(Step::ClosedTabs), When::Closed),
    cmd("Next tab", "Ctrl+Page Down", key(Key::PageDown, CTRL), When::Always),
    cmd("Previous tab", "Ctrl+Page Up", key(Key::PageUp, CTRL), When::Always),
    cmd("Move tab left", "Ctrl+Shift+Page Up", key(Key::PageUp, CTRL_SHIFT), When::Tabs),
    cmd("Move tab right", "Ctrl+Shift+Page Down", key(Key::PageDown, CTRL_SHIFT), When::Tabs),
    cmd("Move tab to...", "", Fire::Step(Step::MoveTabTo), When::MovableTab),
    cmd("Next pane", "Ctrl+Tab", key(Key::Tab, CTRL), When::Panes),
    cmd("Previous pane", "Ctrl+Shift+Tab", key(Key::Tab, CTRL_SHIFT), When::Panes),
    cmd("Go to the sidebar", "F6", key(Key::F6, NONE), When::Always),
    cmd("Split side by side", "F3", Fire::Split(crate::panes::SplitDir::Horizontal), When::Always),
    cmd("Split one above the other", "Shift+F3", Fire::Split(crate::panes::SplitDir::Vertical), When::Always),
    cmd("Close this pane", "Ctrl+Shift+W", key(Key::W, CTRL_SHIFT), When::Panes),
    cmd("Terminal in this folder", "F4", key(Key::F4, NONE), When::Always),
    cmd("Settings", "Ctrl+,", key(Key::Comma, CTRL), When::Always),
    cmd("Keyboard shortcuts", "F1", key(Key::F1, NONE), When::Always),
];

/// What the commands' `When` is judged by.
pub struct State {
    pub marked: usize,
    pub clipboard: bool,
    pub panes: usize,
    pub tabs: usize,
    pub undo: bool,
    pub redo: bool,
    /// Folders to go to, best known first: the open tabs', the sidebar's, the ones visited.
    pub places: Vec<(std::path::PathBuf, &'static str)>,
    pub files: bool,
    pub folder: bool,
    pub archive: bool,
    pub trashed: bool,
    pub in_trash: bool,
    /// The tabs closed in this pane, latest first.
    pub closed: Vec<std::path::PathBuf>,
    /// The settings the check marks show.
    pub hidden: bool,
    pub preview: bool,
    pub sidebar: bool,
    pub grid: bool,
    /// The list is a tree (and not the grid).
    pub tree: bool,
    /// The disk map is showing instead of the list, tree or grid.
    pub map: bool,
    /// Shown in groups (`groups`).
    pub groups: bool,
    /// What the list can be sorted by, with each one's title, and how it is sorted now.
    pub sorts: Vec<(&'static str, crate::model::SortKey)>,
    pub sort: crate::model::SortSpec,
    /// The sidebar's sections: title, index, and whether the folder is in it already.
    pub sections: Vec<(String, usize, bool)>,
    /// The kind of entry the list is narrowed to.
    pub kind: Option<crate::filter::Kind>,
    /// The optional columns shown.
    pub shown: Vec<crate::columns::Column>,
    /// Other panes in visual reading order: pane index, 1-based visual number, current folder.
    pub other_panes: Vec<(usize, usize, std::path::PathBuf)>,
    /// The other Explorer windows: their process, and the folder each shows.
    pub other_windows: Vec<(u32, std::path::PathBuf)>,
    /// Whether this folder has manually dragged column widths that can be reset.
    pub custom_widths: bool,
    /// Whether columns were ticked on the titles and differ from `explorer.local.jsonc`.
    pub columns_ticked: bool,
    /// Per-folder view state for the active folder.
    pub per_folder_view: bool,
    pub view_own: bool,
    pub view_subfolders: bool,
    /// The preview shows an HDR picture or video, and whether it shows it as SDR.
    pub hdr_preview: bool,
    pub sdr_preview: bool,
    /// The drives that are not mounted, as the sidebar lists them (hidden ones left out).
    pub volumes: Vec<crate::mounting::Volume>,
    /// Files or folders are marked that tags can be put on.
    pub taggable: bool,
    /// Pictures are marked, and nothing else.
    pub pictures: bool,
    /// One disk image is marked.
    pub image: bool,
    /// Pictures are marked, and Vanta Viewer is there to open them.
    pub viewable: bool,
    /// One picture or video is marked, and Vanta Paper is there to put it up.
    pub wallpaper: bool,
    /// The search shown can be saved.
    pub searching: bool,
    /// Keys of one's own (`keys`), shown in place of the commands' own.
    pub keys: std::collections::BTreeMap<String, Vec<String>>,
    /// The actions of one's own, and whether each is for what is marked (or for the folder).
    pub actions: Vec<(String, bool)>,
}

/// What a row of the palette does when it is picked.
#[derive(Clone)]
pub enum Pick {
    Fire(Fire),
    /// Go to this folder in the pane you are in.
    Go(std::path::PathBuf),
    /// Sort by this column, ascending (`true`) or descending (`false`).
    Sort(crate::model::SortKey, bool),
    /// Open the marked files with this application.
    Launch(crate::apps::AppEntry),
    /// The dialog with every installed application.
    OtherApp,
    Compress(&'static str),
    /// Put the folder in this sidebar section.
    Sidebar(usize),
    Reopen(std::path::PathBuf),
    /// Narrow the list to this kind; `None`, everything.
    Kind(Option<crate::filter::Kind>),
    /// Show or hide this column.
    Column(crate::columns::Column),
    /// Reset ticked columns back to the ones in `explorer.local.jsonc`.
    ResetColumns,
    /// Move the active tab to the end of `pane`'s tab strip.
    MoveTabToPane(usize),
    /// Move the active tab out into a new Explorer window.
    MoveTabNewWindow,
    /// Move the active tab to the Explorer window of this process.
    MoveTabToWindow(u32),
    /// Copy (`copy = true`) or move (`copy = false`) the marked entries to `pane`'s folder.
    Transfer { pane: usize, copy: bool },
    /// Change this folder's saved view setting.
    FolderView(FolderViewPick),
    /// A new file in this folder: empty (`None`), or a copy of this template.
    NewFile(Option<std::path::PathBuf>),
    /// Mark what is shown whose name matches this pattern.
    SelectMatching(String),
    /// Mount this drive (unlock it first, when it is locked) and open it.
    Mount(crate::mounting::Volume),
    /// Run this action of one's own on what is marked, or on the folder.
    Action(String),
    /// A key asked for a command that cannot run now: why, to say so.
    Refused(String),
    /// Settings, waiting for a key for this command or action.
    SetKey(String),
}

/// A row of the palette.
struct Row {
    label: String,
    /// The key, why it cannot run, or what kind of place it is.
    right: String,
    ok: bool,
    pick: Pick,
    /// A setting: whether it is on.
    check: Option<bool>,
}

impl State {
    /// Said in place of the key when the command cannot run, so the gray is explained.
    fn why_not(&self, w: When) -> &'static str {
        match w {
            When::Always => "",
            When::NotTree => "not in the tree",
            When::Marked => "mark something first",
            When::One => "mark one thing first",
            When::Clipboard => "nothing to paste",
            When::Panes => "there is only one pane",
            When::Tabs => "there is only one tab",
            When::MovableTab => "this is the only tab",
            When::Undo => "nothing to undo",
            When::Redo => "nothing to redo",
            When::Files => "mark files first",
            When::Folder => "mark a folder first",
            When::Archive => "mark an archive first",
            When::Closed => "no tab closed here",
            When::Trashed => "mark something in the trash",
            When::CopyToPane => {
                if self.panes <= 1 {
                    "there is only one pane"
                } else {
                    "mark something first"
                }
            }
            When::MoveToPane => {
                if self.panes <= 1 {
                    "there is only one pane"
                } else if self.in_trash {
                    "cannot move from the trash"
                } else {
                    "mark something first"
                }
            }
            When::CustomWidths => "already automatic",
            When::HdrPreview => "preview an HDR picture or video first",
            When::Unmounted => "every drive is mounted",
            When::Taggable => "mark files outside the trash first",
            When::Pictures => "mark pictures first",
            When::Image => "mark an .iso or .img first",
            When::Viewable => "mark pictures first",
            When::Wallpaper => "mark one picture or video first",
            When::Searching => "search the subfolders for something first",
            When::FolderView => {
                if self.in_trash {
                    "not in the trash"
                } else {
                    "viewPer is set to pane"
                }
            }
        }
    }

    fn allows(&self, w: When) -> bool {
        match w {
            When::Always => true,
            When::Marked => self.marked > 0,
            When::One => self.marked == 1,
            When::Clipboard => self.clipboard,
            When::Panes => self.panes > 1,
            When::Tabs => self.tabs > 1,
            When::MovableTab => self.panes > 1 || self.tabs > 1 || !self.other_windows.is_empty(),
            When::Undo => self.undo,
            When::Redo => self.redo,
            When::Files => self.files,
            When::Folder => self.folder,
            When::Archive => self.archive,
            When::Closed => !self.closed.is_empty(),
            When::Trashed => self.trashed,
            When::CopyToPane => self.marked > 0 && !self.other_panes.is_empty(),
            When::MoveToPane => self.marked > 0 && !self.other_panes.is_empty() && !self.in_trash,
            When::CustomWidths => self.custom_widths,
            When::FolderView => self.per_folder_view && !self.in_trash,
            When::HdrPreview => self.hdr_preview,
            When::NotTree => !self.tree && !self.map,
            When::Unmounted => !self.volumes.is_empty(),
            When::Taggable => self.taggable,
            When::Pictures => self.pictures,
            When::Image => self.image,
            When::Viewable => self.viewable,
            When::Wallpaper => self.wallpaper,
            When::Searching => self.searching,
        }
    }

    fn checked(&self, c: Check) -> Option<bool> {
        match c {
            Check::No => None,
            Check::Hidden => Some(self.hidden),
            Check::Preview => Some(self.preview),
            Check::Sidebar => Some(self.sidebar),
            Check::List => Some(!self.grid && !self.tree && !self.map),
            Check::Grid => Some(self.grid && !self.map),
            Check::Tree => Some(self.tree && !self.map),
            Check::Map => Some(self.map),
            Check::Sdr => Some(self.sdr_preview),
            Check::Groups => Some(self.groups),
        }
    }
}

#[derive(Default)]
pub struct Palette {
    query: String,
    /// Index into the current matches.
    cursor: usize,
    /// A folder's subfolders, read once while its path is being typed.
    children: Option<(std::path::PathBuf, Vec<std::path::PathBuf>)>,
    /// The second list a command opened; Backspace on an empty query goes back.
    step: Option<Step>,
    /// The applications for the marked files, looked up once "Open with" is opened.
    apps: Option<Vec<crate::apps::AppEntry>>,
    /// The templates "New file" offers, read as it opens its second list.
    templates: Vec<std::path::PathBuf>,
    /// A command (or action) to run as if picked, its key having been pressed (`keys`). The
    /// palette is not shown, unless the command opens a second list.
    run: Option<String>,
}

impl Palette {
    pub fn run(label: String) -> Palette {
        Palette { run: Some(label), ..Default::default() }
    }

    /// "Open with" is open and its applications are not looked up yet (main.rs does it, as it
    /// knows the files).
    pub fn wants_apps(&self) -> bool {
        self.step == Some(Step::OpenWith) && self.apps.is_none()
    }

    pub fn set_apps(&mut self, apps: Vec<crate::apps::AppEntry>) {
        self.apps = Some(apps);
    }
}

/// How often each command has been picked, kept in the state folder so the ones used most
/// come first.
mod uses {
    use std::cell::RefCell;
    use std::collections::HashMap;

    thread_local! {
        static USES: RefCell<Option<HashMap<String, u32>>> = const { RefCell::new(None) };
    }

    fn file() -> Option<std::path::PathBuf> {
        crate::model::state_dir().map(|d| d.join("palette.json"))
    }

    fn read() -> HashMap<String, u32> {
        file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn get() -> HashMap<String, u32> {
        USES.with(|u| u.borrow_mut().get_or_insert_with(read).clone())
    }

    /// Counted on disk too, at once: picks are few, and another window may have counted since.
    pub fn count(label: &str) {
        let mut all = read();
        *all.entry(label.to_string()).or_default() += 1;
        if let Some(path) = file() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(text) = serde_json::to_string_pretty(&all) {
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
                    log::warn!("could not write {}", path.display());
                }
            }
        }
        USES.with(|u| *u.borrow_mut() = Some(all));
    }
}

/// `~` for the home folder, as a person writes it.
fn contract(p: &std::path::Path) -> String {
    let home = crate::panes::home_dir();
    match p.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

fn expand(q: &str) -> std::path::PathBuf {
    crate::panes::expand_path(q)
}

/// A query starting with /, ~ or $ is a folder to go to.
fn is_folder_query(q: &str) -> bool {
    q.starts_with('/') || q.starts_with('~') || q.starts_with('$')
}

/// The folders for a query starting with /, ~ or $: the one typed, if it is there; the
/// subfolders of the one typed up to its last /, starting with what follows; directory-valued
/// environment variables when typing `$VAR`; then the known places matching it.
fn folder_rows(query: &str, state: &State, children: &mut Option<(std::path::PathBuf, Vec<std::path::PathBuf>)>) -> Vec<Row> {
    let q = query.trim();
    let mut rows: Vec<Row> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |rows: &mut Vec<Row>, path: std::path::PathBuf, kind: &str| {
        if seen.insert(path.clone()) {
            rows.push(Row { label: contract(&path), right: kind.to_string(), ok: true, pick: Pick::Go(path), check: None });
        }
    };
    let typed = expand(q);
    if typed.is_dir() {
        push(&mut rows, typed.clone(), "folder");
    }
    if q.starts_with('$') && !q.contains('/') {
        let var_needle = q.trim_start_matches('$').trim_start_matches('{').trim_end_matches('}');
        let mut env_hits: Vec<(i32, String, std::path::PathBuf)> = crate::panes::env_dir_vars()
            .into_iter()
            .filter_map(|(name, path)| {
                let s = if var_needle.is_empty() { Some(0) } else { score(var_needle, &name) }?;
                Some((s, name, path))
            })
            .collect();
        env_hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, name, path) in env_hits {
            push(&mut rows, path, &format!("${name}"));
        }
    }
    if let Some(cut) = q.rfind('/') {
        let parent = expand(&q[..=cut]);
        let start = q[cut + 1..].to_lowercase();
        if children.as_ref().is_none_or(|(p, _)| *p != parent) {
            let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(&parent)
                .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
                .unwrap_or_default();
            found.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
            *children = Some((parent.clone(), found));
        }
        if let Some((_, found)) = children.as_ref() {
            for p in found {
                let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                // Hidden ones only once a dot is typed.
                if name.starts_with(&start) && (start.starts_with('.') || !name.starts_with('.')) {
                    push(&mut rows, p.clone(), "folder");
                }
                if rows.len() >= 60 {
                    break;
                }
            }
        }
    }
    let contracted = contract(&typed);
    let needle = contracted.trim_start_matches(['/', '~', '$']);
    let mut known: Vec<(i32, &(std::path::PathBuf, &'static str))> = state
        .places
        .iter()
        .filter_map(|place| {
            let s = if needle.is_empty() { Some(0) } else { score(needle, &contract(&place.0)) }?;
            Some((s, place))
        })
        .collect();
    known.sort_by_key(|(s, _)| -s);
    for (_, (path, kind)) in known {
        push(&mut rows, path.clone(), kind);
    }
    rows
}

/// Ctrl+Shift+P, which also closes it.
pub fn toggle_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift && !i.modifiers.alt && i.key_pressed(Key::P))
}

/// How well `query` matches `text`: every letter of the query in order, with points for
/// letters at the start of a word and for letters that follow each other. Spaces in the query
/// are ignored. `None`: no match.
fn score(query: &str, text: &str) -> Option<i32> {
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let mut at = 0;
    let mut last: Option<usize> = None;
    let mut points = 0;
    for q in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let word_start = |i: usize| i == 0 || !text[i - 1].is_alphanumeric();
        let next = (at..text.len()).find(|&i| text[i] == q)?;
        // Unless it follows the last letter, the same letter at a word start further on is
        // the better match: "hid" is "hidden", not the h in "Show".
        let found = if last.is_some_and(|l| next == l + 1) {
            next
        } else {
            (next..text.len()).find(|&i| text[i] == q && word_start(i)).unwrap_or(next)
        };
        if word_start(found) {
            points += 10;
        }
        if last.is_some_and(|l| found == l + 1) {
            points += 5;
        }
        points -= (found - at) as i32;
        last = Some(found);
        at = found + 1;
    }
    Some(points)
}

/// What being picked `n` times adds to a command's match: enough to lift the ones used most
/// above others that match about as well, not above a clearly better match.
fn use_bonus(n: u32) -> i32 {
    ((n as f32 + 1.0).log2() * 2.0).min(8.0) as i32
}

/// The row's command or action, to set a key for, unless it cannot have one.
fn set_key_for(row: &Row) -> Option<Pick> {
    match &row.pick {
        Pick::Fire(_) | Pick::Action(_) if !crate::keys::fixed(&row.label) => Some(Pick::SetKey(row.label.clone())),
        _ => None,
    }
}

/// The commands matching `query`, best first, those that can run before those that cannot.
/// With nothing typed, the ones used most come first, the rest in the list's order.
#[cfg(test)]
fn matches(query: &str, state: &State, uses: &std::collections::HashMap<String, u32>) -> Vec<(&'static Command, bool)> {
    scored_matches(query, state, uses).into_iter().map(|(_, c, ok)| (c, ok)).collect()
}

/// `matches`, with how well each matched.
fn scored_matches(query: &str, state: &State, uses: &std::collections::HashMap<String, u32>) -> Vec<(i32, &'static Command, bool)> {
    let used = |c: &Command| uses.get(c.label).copied().unwrap_or(0);
    let mut found: Vec<(i32, &'static Command, bool)> = COMMANDS
        .iter()
        .filter_map(|c| {
            let s = if query.trim().is_empty() {
                Some(used(c).min(i32::MAX as u32) as i32)
            } else {
                // The keys count too, below the name: "f3" finds the splits.
                score(query, c.label).or_else(|| score(query, c.keys).map(|s| s - 20)).map(|s| s + use_bonus(used(c)))
            }?;
            Some((s, c, state.allows(c.when)))
        })
        .collect();
    // Stable: equal scores keep the list's order.
    found.sort_by_key(|(s, _, ok)| (!ok, -s));
    found
}

/// The rows of a second list, those matching `query` (all, with nothing typed) in its order.
fn step_rows(step: Step, query: &str, state: &State, apps: Option<&[crate::apps::AppEntry]>, templates: &[std::path::PathBuf]) -> Vec<Row> {
    let row = |label: String, right: &str, ok: bool, pick: Pick, check: Option<bool>| Row { label, right: right.to_string(), ok, pick, check };
    let pane_label = |n: usize| {
        if state.other_panes.len() == 1 {
            "Other pane".to_string()
        } else {
            format!("Pane {n}")
        }
    };
    let mut rows: Vec<Row> = match step {
        Step::SortBy | Step::SortByReverse => {
            let ascending = step == Step::SortBy;
            state
                .sorts
                .iter()
                .map(|&(title, key)| {
                    let now = state.sort.key == key && state.sort.ascending == ascending;
                    let right = if now {
                        if ascending { "ascending" } else { "descending" }
                    } else {
                        ""
                    };
                    row(title.to_string(), right, true, Pick::Sort(key, ascending), Some(now))
                })
                .collect()
        }
        Step::OpenWith => {
            let mut rows: Vec<Row> = apps.unwrap_or_default().iter().map(|a| row(a.name.clone(), "", true, Pick::Launch(a.clone()), None)).collect();
            rows.push(row("Other application...".into(), "every installed one", true, Pick::OtherApp, None));
            rows
        }
        Step::CompressTo => COMPRESS_FORMATS.iter().map(|f| row(f.to_string(), "", true, Pick::Compress(f), None)).collect(),
        Step::AddToSidebar => state
            .sections
            .iter()
            .map(|(title, index, there)| row(title.clone(), if *there { "already there" } else { "" }, !there, Pick::Sidebar(*index), None))
            .collect(),
        Step::ClosedTabs => state.closed.iter().map(|p| row(contract(p), "closed tab", true, Pick::Reopen(p.clone()), None)).collect(),
        Step::FilterType => std::iter::once(row("Everything".into(), "", true, Pick::Kind(None), Some(state.kind.is_none())))
            .chain(crate::filter::Kind::ALL.iter().map(|&k| row(k.title().into(), "", true, Pick::Kind(Some(k)), Some(state.kind == Some(k)))))
            .collect(),
        Step::Columns => {
            let mut rows: Vec<Row> = crate::columns::Column::OPTIONAL
                .iter()
                .map(|&c| row(c.title().into(), "", true, Pick::Column(c), Some(state.shown.contains(&c))))
                .collect();
            if state.columns_ticked {
                rows.push(row("As in the settings".into(), "from explorer.local.jsonc", true, Pick::ResetColumns, None));
            }
            rows
        }
        Step::MoveTabTo => {
            let mut rows: Vec<Row> = state
                .other_panes
                .iter()
                .map(|(idx, n, path)| row(pane_label(*n), &contract(path), true, Pick::MoveTabToPane(*idx), None))
                .collect();
            let one = state.other_windows.len() == 1;
            rows.extend(state.other_windows.iter().enumerate().map(|(i, (pid, folder))| {
                let label = if one { "Other window".to_string() } else { format!("Window {}", i + 1) };
                row(label, &contract(folder), true, Pick::MoveTabToWindow(*pid), None)
            }));
            rows.push(row("New window".into(), "", true, Pick::MoveTabNewWindow, None));
            rows
        }
        Step::CopyToPane | Step::MoveToPane => {
            let copy = step == Step::CopyToPane;
            state
                .other_panes
                .iter()
                .map(|(idx, n, path)| row(pane_label(*n), &contract(path), true, Pick::Transfer { pane: *idx, copy }, None))
                .collect()
        }
        Step::FolderView => vec![
            row("Use this view in subfolders".into(), "", true, Pick::FolderView(FolderViewPick::Subfolders), Some(state.view_subfolders)),
            row("Use this view as the default".into(), "every folder without its own", true, Pick::FolderView(FolderViewPick::Default), None),
            row(
                "Forget this folder's view".into(),
                if state.view_own { "" } else { "no view saved here" },
                state.view_own,
                Pick::FolderView(FolderViewPick::Forget),
                None,
            ),
        ],
        Step::NewFile => std::iter::once(row("Empty file".into(), "", true, Pick::NewFile(None), None))
            .chain(templates.iter().map(|t| {
                let name = t.file_name().unwrap_or_default().to_string_lossy().into_owned();
                row(name, "template", true, Pick::NewFile(Some(t.clone())), None)
            }))
            .collect(),
        Step::MountDrive => state
            .volumes
            .iter()
            .map(|v| {
                let size = crate::mounting::volumes::size_text(v.size);
                let right = if v.locked { format!("{size}, locked") } else { format!("{size}, {}", v.fstype) };
                row(v.name.clone(), &right, true, Pick::Mount(v.clone()), None)
            })
            .collect(),
        // What is typed is the pattern, not a filter on rows, so the one row stays.
        Step::SelectMatching => {
            let pattern = query.trim();
            return vec![if pattern.is_empty() {
                row("Type a pattern".into(), "", false, Pick::SelectMatching(String::new()), None)
            } else {
                row(format!("Select {pattern}"), "upper and lower case alike", true, Pick::SelectMatching(pattern.to_string()), None)
            }];
        }
    };
    if !query.trim().is_empty() {
        let mut scored: Vec<(i32, Row)> = rows.into_iter().filter_map(|r| Some((score(query, &r.label)?, r))).collect();
        scored.sort_by_key(|(s, r)| (!r.ok, -s));
        rows = scored.into_iter().map(|(_, r)| r).collect();
    }
    rows
}

/// The keys shown for a command or action: its own, or the ones set for it.
fn keys_text(label: &str, own: &str, state: &State) -> String {
    crate::keys::keys_of(label, own, &state.keys).join(", ")
}

/// A command picked from the first list: what it does, or `None` when it opens a second list
/// (`palette.step`), the palette staying.
fn begin(palette: &mut Palette, fire: &Fire, state: &State) -> Option<Pick> {
    let step = match fire {
        Fire::Step(step) => *step,
        // A plain new file at once when there are no templates to choose from.
        Fire::Menu(Menu::NewFile) => {
            palette.templates = crate::fileops::templates();
            if palette.templates.is_empty() {
                return Some(Pick::Fire(fire.clone()));
            }
            Step::NewFile
        }
        Fire::Transfer { copy } if state.other_panes.len() == 1 => return Some(Pick::Transfer { pane: state.other_panes[0].0, copy: *copy }),
        Fire::Transfer { copy } => {
            if *copy {
                Step::CopyToPane
            } else {
                Step::MoveToPane
            }
        }
        _ => return Some(Pick::Fire(fire.clone())),
    };
    palette.step = Some(step);
    palette.query.clear();
    palette.cursor = 0;
    None
}

/// A key pressed for `label`: what it picks, as if picked here, when it can run.
fn run_by_key(palette: &mut Palette, label: String, state: &State) -> Option<Pick> {
    if let Some(c) = COMMANDS.iter().find(|c| c.label == label) {
        if !state.allows(c.when) {
            return Some(Pick::Refused(format!("{label}: {}", state.why_not(c.when))));
        }
        return begin(palette, &c.fire, state);
    }
    match state.actions.iter().find(|(name, _)| *name == label) {
        Some((_, true)) => Some(Pick::Action(label)),
        Some((_, false)) => Some(Pick::Refused(format!("{label} is not for what is marked"))),
        None => None,
    }
}

/// A check mark, drawn so it does not hang on the font having one.
fn check_mark(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    let pts = [center + egui::vec2(-4.5, 0.0), center + egui::vec2(-1.5, 3.5), center + egui::vec2(4.5, -3.5)];
    painter.line(pts.to_vec(), egui::Stroke::new(1.6, color));
}

/// Draws the palette. Returns what was picked, and whether it is to close.
pub fn show(ctx: &egui::Context, palette: &mut Palette, state: &State) -> (Option<Pick>, bool) {
    if let Some(label) = palette.run.take() {
        match run_by_key(palette, label, state) {
            Some(pick) => return (Some(pick), true),
            // A second list opened: shown below.
            None if palette.step.is_some() => {}
            None => return (None, true),
        }
    }
    let id = egui::Id::new("palette");
    let area = egui::Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 72.0));
    let mut pick = None;
    // The label of the row picked, to count it.
    let mut picked: Option<String> = None;
    let mut close = false;
    let resp = egui::Modal::new(id).area(area).show(ctx, |ui| {
        ui.set_width(560.0);
        let empty = palette.query.is_empty();
        let (down, up, enter, set_key, escape, tab, back) = ui.input_mut(|i| {
            (
                i.consume_key(NONE, Key::ArrowDown),
                i.consume_key(NONE, Key::ArrowUp),
                i.consume_key(NONE, Key::Enter),
                i.consume_key(CTRL, Key::Enter),
                i.consume_key(NONE, Key::Escape),
                i.consume_key(NONE, Key::Tab),
                empty && palette.step.is_some() && i.consume_key(NONE, Key::Backspace),
            )
        });
        let mut snap = false;
        if back {
            palette.step = None;
            palette.apps = None;
            palette.cursor = 0;
            snap = true;
        }
        let hint = match palette.step {
            Some(Step::SelectMatching) => "A pattern like *.jpg or IMG_2026*; Backspace to go back".to_string(),
            Some(step) => format!("{}: type to narrow, Backspace to go back", step.title()),
            None => "Type a command, or /, ~ or $ for a folder; Ctrl+Enter sets a key".to_string(),
        };
        let edit_id = egui::Id::new("palette-query");
        let mut edit = ui.add(
            egui::TextEdit::singleline(&mut palette.query)
                .id(edit_id)
                .hint_text(hint)
                .desired_width(f32::INFINITY),
        );
        edit.request_focus();
        // New contents, not the keys, moved the marking: it is put in place, not glided.
        snap |= edit.changed();
        if edit.changed() {
            palette.cursor = 0;
        }
        let folders = palette.step.is_none() && is_folder_query(palette.query.trim());
        let rows: Vec<Row> = if let Some(step) = palette.step {
            step_rows(step, &palette.query, state, palette.apps.as_deref(), &palette.templates)
        } else if folders {
            folder_rows(&palette.query, state, &mut palette.children)
        } else {
            let uses = uses::get();
            let mut found: Vec<(i32, Row)> = scored_matches(&palette.query, state, &uses)
                .into_iter()
                .map(|(s, c, ok)| {
                    let right = if ok { keys_text(c.label, c.keys, state) } else { state.why_not(c.when).to_string() };
                    (s, Row { label: c.label.to_string(), right, ok, pick: Pick::Fire(c.fire.clone()), check: state.checked(c.check) })
                })
                .collect();
            // The actions of one's own, among the commands.
            for (name, ok) in &state.actions {
                let used = uses.get(name).copied().unwrap_or(0);
                let s = if palette.query.trim().is_empty() { Some(used.min(i32::MAX as u32) as i32) } else { score(&palette.query, name).map(|s| s + use_bonus(used)) };
                if let Some(s) = s {
                    let right = if *ok { keys_text(name, "", state) } else { "not for what is marked".to_string() };
                    found.push((s, Row { label: name.clone(), right, ok: *ok, pick: Pick::Action(name.clone()), check: None }));
                }
            }
            found.sort_by_key(|(s, r)| (!r.ok, -s));
            found.into_iter().map(|(_, r)| r).collect()
        };
        // Room at the left for the check marks, when the list has any.
        let gutter = if rows.iter().any(|r| r.check.is_some()) { 20.0 } else { 0.0 };
        let runnable = rows.iter().filter(|r| r.ok).count();
        let moved = down || up;
        if runnable > 0 {
            if down {
                palette.cursor = (palette.cursor + 1) % runnable;
            } else if up {
                palette.cursor = (palette.cursor + runnable - 1) % runnable;
            }
            palette.cursor = palette.cursor.min(runnable - 1);
        }
        // Tab fills in the folder the cursor is on, to go on typing below it.
        if tab && folders {
            if let Some(Row { pick: Pick::Go(p), .. }) = rows.get(palette.cursor) {
                palette.query = format!("{}/", contract(p).trim_end_matches('/'));
                palette.cursor = 0;
                snap = true;
                let end = egui::text::CCursor::new(palette.query.chars().count());
                if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), edit_id) {
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                    st.store(ui.ctx(), edit_id);
                }
                edit.mark_changed();
                ui.ctx().request_repaint();
            }
        }
        ui.add_space(4.0);
        let text = ui.visuals().strong_text_color();
        let font = egui::TextStyle::Body.resolve(ui.style());
        // Keep the scroll area tall enough for its rows after a narrower query shrinks the modal.
        let list_h = ((rows.len().max(1) as f32) * (26.0 + ui.spacing().item_spacing.y)).min(360.0);
        egui::ScrollArea::vertical().min_scrolled_height(list_h).max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
            let mut glider = crate::browser::Glider::begin(ui);
            if rows.is_empty() {
                let none = if folders {
                    "No folder by that name"
                } else if palette.step.is_some() {
                    "Nothing by that name"
                } else {
                    "No command by that name"
                };
                ui.label(egui::RichText::new(none).color(text.gamma_multiply(0.5)));
            }
            for (i, row) in rows.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::click());
                if row.ok && resp.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                    // The mouse moves it: straight there, as the pointer is already.
                    snap |= palette.cursor != i;
                    palette.cursor = i;
                }
                let current = row.ok && i == palette.cursor;
                if current {
                    glider.chosen(rect);
                    if moved {
                        ui.scroll_to_rect(rect, None);
                    }
                }
                let ink = if current { ui.visuals().selection.stroke.color } else if row.ok { text } else { text.gamma_multiply(0.4) };
                let right_w = ui.painter().layout_no_wrap(row.right.clone(), font.clone(), ink).size().x;
                let label = crate::text::elide_start(ui, &row.label, (rect.width() - right_w - 32.0 - gutter).max(40.0));
                if row.check == Some(true) {
                    check_mark(ui.painter(), rect.left_center() + egui::vec2(8.0 + gutter * 0.5, 0.0), ink);
                }
                ui.painter().text(rect.left_center() + egui::vec2(8.0 + gutter, 0.0), egui::Align2::LEFT_CENTER, label, font.clone(), ink);
                ui.painter().text(rect.right_center() - egui::vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, &row.right, font.clone(), ink.gamma_multiply(if row.ok { 0.6 } else { 1.0 }));
                if resp.clicked() && row.ok {
                    pick = Some(row.pick.clone());
                    picked = Some(row.label.clone());
                }
                // A right-click sets its key, as Ctrl+Enter does, whether it can run now or not.
                if resp.secondary_clicked() {
                    if let Some(p) = set_key_for(row) {
                        pick = Some(p);
                    }
                }
            }
            let fill = ui.visuals().selection.bg_fill;
            glider.finish(ui, egui::Id::new("palette-glide"), crate::browser::animations(ui.ctx()), snap, 4.0, fill);
        });
        if enter {
            if let Some(r) = rows.get(palette.cursor).filter(|r| r.ok) {
                pick = Some(r.pick.clone());
                picked = Some(r.label.clone());
            }
        }
        if set_key {
            if let Some(p) = rows.get(palette.cursor).filter(|r| r.ok).and_then(set_key_for) {
                pick = Some(p);
            }
        }
        // A command picked from the first list is counted; one that opens a second list opens
        // it here, the palette staying.
        if palette.step.is_none() {
            match (pick.clone(), &picked) {
                (Some(Pick::Fire(fire)), Some(label)) => {
                    uses::count(label);
                    pick = begin(palette, &fire, state);
                    if pick.is_none() {
                        ui.ctx().request_repaint();
                    }
                }
                (Some(Pick::Action(_)), Some(label)) => uses::count(label),
                _ => {}
            }
        }
        // A column is ticked where it is, the list staying open for the next.
        let keep_open = matches!(pick, Some(Pick::Column(_) | Pick::ResetColumns));
        if escape || (pick.is_some() && !keep_open) {
            edit.surrender_focus();
            close = true;
        }
    });
    if resp.backdrop_response.clicked() {
        close = true;
    }
    (pick, close)
}

/// A key the palette pressed, to let go of in the next frame.
pub struct Release {
    key: Key,
    /// The modifiers really held when it was pressed.
    held: Modifiers,
}

/// Presses `fire` in this frame's input, before egui sees it. egui keeps the modifiers it is
/// told of and counts a key as held until it is let go, so a pressed key is let go, and the
/// real modifiers told again, in the next frame (`release`).
pub fn press(fire: Fire, raw: &mut egui::RawInput, ctx: &egui::Context) -> Option<Release> {
    let event = match fire {
        Fire::Key(key, modifiers) => {
            let held = ctx.input(|i| i.modifiers);
            raw.events.push(egui::Event::ModifiersChanged(modifiers));
            raw.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
            return Some(Release { key, held });
        }
        Fire::Copy => egui::Event::Copy,
        Fire::Cut => egui::Event::Cut,
        Fire::Paste => egui::Event::Paste(String::new()),
        Fire::CopyPath => {
            ctx.data_mut(|d| d.insert_temp(egui::Id::new(crate::browser::COPY_PATH_KEY), true));
            return None;
        }
        // Done by main.rs, or the palette itself, as it is chosen.
        Fire::Split(_) | Fire::Step(_) | Fire::Transfer { .. } | Fire::ResetColumnWidths | Fire::Menu(_) | Fire::Select(_) | Fire::PreviewSdr => return None,
    };
    raw.events.push(event);
    None
}

pub fn release(r: Release, raw: &mut egui::RawInput) {
    raw.events.insert(0, egui::Event::Key { key: r.key, physical_key: None, pressed: false, repeat: false, modifiers: r.held });
    raw.events.insert(0, egui::Event::ModifiersChanged(r.held));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State {
            marked: 0,
            clipboard: false,
            panes: 1,
            tabs: 1,
            undo: false,
            redo: false,
            places: Vec::new(),
            files: false,
            folder: false,
            archive: false,
            trashed: false,
            in_trash: false,
            closed: Vec::new(),
            hidden: false,
            preview: false,
            sidebar: true,
            grid: false,
            tree: false,
            map: false,
            groups: false,
            sorts: Vec::new(),
            sort: crate::model::SortSpec::default(),
            sections: Vec::new(),
            kind: None,
            shown: Vec::new(),
            other_panes: Vec::new(),
            other_windows: Vec::new(),
            custom_widths: false,
            columns_ticked: false,
            per_folder_view: true,
            view_own: false,
            view_subfolders: false,
            hdr_preview: false,
            sdr_preview: false,
            volumes: Vec::new(),
            taggable: false,
            pictures: false,
            image: false,
            viewable: false,
            wallpaper: false,
            searching: false,
            keys: Default::default(),
            actions: Vec::new(),
        }
    }

    fn first(query: &str) -> &'static str {
        matches(query, &state(), &Default::default()).first().map(|(c, _)| c.label).unwrap_or("")
    }

    #[test]
    fn finds_by_initials_and_words() {
        assert_eq!(first("spl"), "Split side by side");
        assert_eq!(first("new tab"), "New tab");
        assert_eq!(first("hide side"), "Show or hide the sidebar");
        assert_eq!(first("go side"), "Go to the sidebar");
        assert_eq!(first("hid"), "Show hidden files");
        assert_eq!(first("f3"), "Split side by side");
        assert!(score("xyz", "Reload").is_none());
    }

    #[test]
    fn what_cannot_run_comes_last() {
        let found = matches("", &state(), &Default::default());
        let first_off = found.iter().position(|(_, ok)| !ok).unwrap();
        assert!(found[first_off..].iter().all(|(_, ok)| !ok));
        // One pane: closing it cannot run, splitting can.
        assert!(found.iter().any(|(c, ok)| c.label == "Close this pane" && !ok));
        assert!(found.iter().any(|(c, ok)| c.label == "Split side by side" && *ok));
        // Several: splitting still can.
        let several = State { panes: 3, ..state() };
        assert!(matches("split", &several, &Default::default()).iter().all(|(_, ok)| *ok));
    }

    #[test]
    fn a_slash_or_tilde_goes_to_folders() {
        let dir = std::env::temp_dir().join(format!("vx-palette-{}", std::process::id()));
        for d in ["Alpha", "alpine", "Beta", ".hidden"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("afile"), "").unwrap();
        let state = State { places: vec![(std::path::PathBuf::from("/usr/share"), "sidebar")], ..state() };
        let mut cache = None;
        let names = |rows: Vec<Row>| rows.into_iter().map(|r| r.label).collect::<Vec<_>>();
        // Typed up to a slash: the subfolders starting with what follows, files and hidden
        // ones left out; then the known places.
        let q = format!("{}/al", dir.display());
        let got = names(folder_rows(&q, &state, &mut cache));
        assert_eq!(&got[..2], [contract(&dir.join("Alpha")), contract(&dir.join("alpine"))]);
        assert!(!got.iter().any(|g| g.ends_with("afile") || g.ends_with(".hidden")));
        // A folder that is there comes first.
        let q = format!("{}/Beta", dir.display());
        assert_eq!(names(folder_rows(&q, &state, &mut None))[0], contract(&dir.join("Beta")));
        // "/sha" matches the known place by its letters.
        assert!(names(folder_rows("/sha", &state, &mut None)).contains(&"/usr/share".to_string()));
        assert!(is_folder_query("~/x") && is_folder_query("/x") && is_folder_query("$HOME") && !is_folder_query("x"));
        assert!(names(folder_rows("$HOME", &state, &mut None)).contains(&"~".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_most_used_come_first() {
        let mut uses = std::collections::HashMap::new();
        uses.insert("Reload".to_string(), 3);
        // Nothing typed: the one used most first.
        assert_eq!(matches("", &state(), &uses)[0].0.label, "Reload");
        // Typed: a small lift, not above a clearly better match.
        uses.insert("Show or hide the sidebar".to_string(), 50);
        assert_eq!(matches("spl", &state(), &uses)[0].0.label, "Split side by side");
    }

    #[test]
    fn second_lists() {
        use crate::model::SortKey;
        let st = State {
            sorts: vec![("Name", SortKey::Name), ("Size", SortKey::Size), ("Modified", SortKey::Modified)],
            closed: vec![std::path::PathBuf::from("/tmp")],
            ..state()
        };
        let rows = step_rows(Step::SortBy, "", &st, None, &[]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].check, Some(true));
        assert_eq!(step_rows(Step::SortBy, "mod", &st, None, &[])[0].label, "Modified");
        // Reverse sort checks descending, so ascending Name is not ticked there.
        let rev = step_rows(Step::SortByReverse, "", &st, None, &[]);
        assert_eq!(rev.len(), 3);
        assert_eq!(rev[0].check, Some(false));
        assert!(matches!(rev[2].pick, Pick::Sort(SortKey::Modified, false)));
        // Open with always offers the full list at the end.
        assert_eq!(step_rows(Step::OpenWith, "", &st, Some(&[]), &[]).last().unwrap().label, "Other application...");
        assert_eq!(step_rows(Step::ClosedTabs, "", &st, None, &[])[0].label, "/tmp");
        assert_eq!(step_rows(Step::CompressTo, "zip", &st, None, &[])[0].label, "zip");
    }

    #[test]
    fn tabs_panes_and_columns_lists() {
        let two = State {
            panes: 2,
            marked: 1,
            other_panes: vec![(1, 2, std::path::PathBuf::from("/tmp"))],
            columns_ticked: true,
            view_own: true,
            view_subfolders: true,
            ..state()
        };
        let mv = step_rows(Step::MoveTabTo, "", &two, None, &[]);
        assert_eq!(mv.len(), 2);
        assert_eq!(mv[0].label, "Other pane");
        assert_eq!(mv[1].label, "New window");
        assert!(matches!(mv[0].pick, Pick::MoveTabToPane(1)));
        assert!(matches!(mv[1].pick, Pick::MoveTabNewWindow));

        let three = State {
            panes: 3,
            marked: 2,
            other_panes: vec![
                (1, 2, std::path::PathBuf::from("/tmp")),
                (2, 3, std::path::PathBuf::from("/var")),
            ],
            ..state()
        };
        let cp = step_rows(Step::CopyToPane, "", &three, None, &[]);
        assert_eq!(cp.len(), 2);
        assert_eq!(cp[0].label, "Pane 2");
        assert_eq!(cp[1].label, "Pane 3");
        assert!(matches!(cp[1].pick, Pick::Transfer { pane: 2, copy: true }));

        let cols = step_rows(Step::Columns, "", &two, None, &[]);
        assert_eq!(cols.last().unwrap().label, "As in the settings");
        assert!(matches!(cols.last().unwrap().pick, Pick::ResetColumns));

        let fv = step_rows(Step::FolderView, "", &two, None, &[]);
        assert_eq!(fv.len(), 3);
        assert_eq!(fv[0].check, Some(true));
        assert!(fv[2].ok);
    }

    #[test]
    fn new_file_and_select_matching_lists() {
        let templates = [std::path::PathBuf::from("/t/Document.odt"), std::path::PathBuf::from("/t/Script.sh")];
        let rows = step_rows(Step::NewFile, "", &state(), None, &templates);
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Empty file", "Document.odt", "Script.sh"]);
        assert!(matches!(&rows[2].pick, Pick::NewFile(Some(p)) if p.ends_with("Script.sh")));
        // The query is the pattern: one row, whatever is typed, and none to pick until then.
        let typed = step_rows(Step::SelectMatching, "*.JPG ", &state(), None, &[]);
        assert_eq!(typed.len(), 1);
        assert!(typed[0].ok && matches!(&typed[0].pick, Pick::SelectMatching(p) if p == "*.JPG"));
        assert!(!step_rows(Step::SelectMatching, "", &state(), None, &[])[0].ok);
    }

    #[test]
    fn a_key_runs_its_command_as_the_palette_would() {
        let st = State { actions: vec![("Shrink".into(), true), ("Compare".into(), false)], ..state() };
        let mut p = Palette::default();
        assert!(matches!(run_by_key(&mut p, "New tab".into(), &st), Some(Pick::Fire(Fire::Key(Key::T, _)))));
        // One pane: a refusal, said.
        assert!(matches!(run_by_key(&mut p, "Close this pane".into(), &st), Some(Pick::Refused(w)) if w == "Close this pane: there is only one pane"));
        // A second list opens, the palette shown at it.
        assert!(run_by_key(&mut p, "Sort by...".into(), &st).is_none());
        assert_eq!(p.step, Some(Step::SortBy));
        assert!(matches!(run_by_key(&mut Palette::default(), "Shrink".into(), &st), Some(Pick::Action(a)) if a == "Shrink"));
        assert!(matches!(run_by_key(&mut Palette::default(), "Compare".into(), &st), Some(Pick::Refused(_))));
        assert!(run_by_key(&mut Palette::default(), "Gone since".into(), &st).is_none());
    }

    /// What was added with a button, a menu entry or a dialog has a command too, which can run
    /// where it makes sense, and says why where it does not.
    #[test]
    fn what_has_a_button_has_a_command() {
        type Marked = fn(&mut State);
        let cases: [(&str, Marked); 6] = [
            ("Tags...", |s| s.taggable = true),
            ("Save search", |s| s.searching = true),
            ("Open in Vanta Viewer", |s| s.viewable = true),
            ("Set as wallpaper", |s| s.wallpaper = true),
            ("Mount disk image", |s| s.image = true),
            ("Convert to...", |s| s.pictures = true),
        ];
        for (label, with) in cases {
            let c = COMMANDS.iter().find(|c| c.label == label).unwrap_or_else(|| panic!("no command {label}"));
            assert!(!state().allows(c.when), "{label} with nothing marked");
            assert!(!state().why_not(c.when).is_empty(), "{label} says why not");
            let mut s = state();
            with(&mut s);
            assert!(s.allows(c.when), "{label}");
            assert!(matches!(c.fire, Fire::Menu(_)));
        }
        // The four buttons in the path row, each with the key its tooltip names.
        for (label, key) in [("List view", "Ctrl+1"), ("Grid view", "Ctrl+2"), ("Tree view", "Ctrl+3"), ("Disk map", "Ctrl+4")] {
            assert!(COMMANDS.iter().any(|c| c.label == label && c.keys == key && state().allows(c.when)), "{label}");
        }
    }

    #[test]
    fn mount_drive_lists_the_drives_that_are_not_mounted() {
        assert!(!state().allows(When::Unmounted));
        let (blocks, drives) = crate::mounting::volumes::tests::machine();
        let st = State { volumes: crate::mounting::volumes::unmounted(&blocks, &drives), ..state() };
        assert!(st.allows(When::Unmounted));
        let rows = step_rows(Step::MountDrive, "", &st, None, &[]);
        let shown: Vec<(&str, &str)> = rows.iter().map(|r| (r.label.as_str(), r.right.as_str())).collect();
        assert_eq!(shown, [("Win11 Performance", "512 GB, ntfs"), ("300 MB Volume", "300 MB, vfat"), ("28 GB Volume", "28 GB, locked")]);
        assert!(matches!(&step_rows(Step::MountDrive, "win", &st, None, &[])[0].pick, Pick::Mount(v) if v.name == "Win11 Performance"));
    }
}
