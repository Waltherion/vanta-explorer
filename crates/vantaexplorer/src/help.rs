//! F1: the keyboard shortcuts, and which build this is and when it was made. No button for it:
//! the toolbar stays as it is, and F1 is where help is everywhere else.

use std::time::{Duration, UNIX_EPOCH};

const COMMIT: &str = env!("VANTA_EXPLORER_COMMIT");
const COMMIT_TIME: &str = env!("VANTA_EXPLORER_COMMIT_TIME");
const BUILT: &str = env!("VANTA_EXPLORER_BUILT");
/// Where Explorer is published on its own: news, issues, the package.
const HOME: &str = "https://github.com/Waltherion/vanta-explorer";

/// Kept by hand next to the code that handles each key; check it here when one changes.
const GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "Moving around",
        &[
            ("Arrows, Page Up/Down, Home/End", "Move the selection (with Shift: extend it)"),
            ("Enter", "Open"),
            ("Ctrl+Enter", "Open the marked folder in a new tab"),
            ("Alt+Up", "Parent folder"),
            ("Right, Left (list)", "Into the marked folder, out to the parent"),
            ("Right, Left (tree)", "Open the marked folder or go into it; close it or go to the folder it is in"),
            ("*, Shift+click a triangle (tree)", "Open every level under the folder"),
            ("Backspace, Alt+Left", "Back"),
            ("Alt+Right", "Forward"),
            ("Alt+Home", "Home folder"),
            ("Ctrl+L", "Type a path (~ and $VAR expand)"),
            ("F5", "Reload"),
            ("Typing", "Filter this folder by name"),
            ("Ctrl+F", "Search the subfolders too: by name, or Contents for the text inside files"),
            ("ext:pdf size:>10m mod:<7d", "In the filter or search: only that type, size or age (also <, >; k m g; h d w mo y)"),
            ("Escape", "Clear the filter"),
        ],
    ),
    (
        "Files",
        &[
            ("Ctrl+C, Ctrl+X, Ctrl+V", "Copy, cut, paste (also between windows)"),
            ("Ctrl+Shift+V", "Paste as links to the copied files"),
            ("Ctrl+Alt+C", "Copy the path as text"),
            ("Ctrl+A", "Select all"),
            ("Ctrl+arrows, Ctrl+Home/End", "Move the cursor without changing the selection"),
            ("Ctrl+Shift+arrows, Ctrl+Shift+Home/End", "Add a range to the selection"),
            ("Ctrl+Space", "Mark or unmark the entry at the cursor"),
            ("F2", "Rename"),
            ("Ctrl+Shift+N", "New folder"),
            ("Delete", "Move to the trash"),
            ("Shift+Delete", "Delete for good (asks first)"),
            ("Ctrl+Z, Ctrl+Y", "Undo, redo"),
            ("Alt+Enter", "Properties (of the folder, when nothing is marked)"),
            ("F10, Menu key", "The right-click menu (of the folder, when nothing is marked)"),
            ("Ctrl+E", "Edit a text file in the preview; Ctrl+S saves, Escape stops"),
            ("Drag", "Move; with Ctrl: copy; with the right button: ask (copy, move or link)"),
            ("Click an arrow in the path", "The folders in the one before it"),
        ],
    ),
    (
        "View",
        &[
            ("Space", "Show or hide the preview"),
            ("Ctrl+H", "Show hidden files"),
            ("H", "In the preview: an HDR picture or video as HDR or as SDR (tone mapped), to compare"),
            ("Ctrl+1, Ctrl+2, Ctrl+3, Ctrl+4", "List, grid, tree, disk map"),
            ("Ctrl+Plus, Ctrl+Minus, Ctrl+scroll", "Bigger, smaller"),
            ("Ctrl+0", "Default size"),
            ("F9", "Show or hide the sidebar"),
        ],
    ),
    (
        "Tabs and panes",
        &[
            ("Ctrl+T, Ctrl+W", "New tab, close tab"),
            ("Ctrl+Shift+T", "Reopen the last closed tab"),
            ("Ctrl+Alt+T", "New tab acting as administrator (asks for the password)"),
            ("Ctrl+Page Down, Ctrl+Page Up", "Next, previous tab"),
            ("Ctrl+Shift+Page Up, Ctrl+Shift+Page Down", "Move the tab left, right"),
            ("Ctrl+Tab, Ctrl+Shift+Tab", "Next, previous pane"),
            ("Ctrl+Alt+arrows", "The pane that way; left of the leftmost: the sidebar"),
            ("F6", "Into the sidebar and back (there: arrows, Enter, F10, Escape)"),
            ("Ctrl+Alt+Right (rightmost pane)", "Into the preview: arrows and Page Up/Down scroll, Ctrl+Page Up/Down turn pages and sheets, Escape goes back"),
            ("F3, Shift+F3", "Split the pane side by side, one above the other"),
            ("Ctrl+Shift+W", "Close the pane"),
        ],
    ),
    (
        "Other",
        &[
            ("Ctrl+Shift+P", "Command palette: every command by name; /, ~ or $ first: go to a folder (Tab fills it in)"),
            ("In the palette", "Select matching (*.jpg), Select the same type, Invert selection, New file from a template, Mount drive"),
            ("Click a dimmed drive", "Mount it and open it (an encrypted one asks for its passphrase); right-click a drive to unmount, safely remove, move or hide it"),
            ("Dialogs", "Left, Right or Tab choose a button, Enter picks, Escape cancels"),
            ("In Properties", "Tab or the arrows go along its fields, buttons and boxes; Space or Enter presses one, Escape closes"),
            ("F4", "Terminal in this folder"),
            ("Ctrl+,", "Settings"),
            ("F1", "This window"),
        ],
    ),
];

const OPEN: &str = "help-open";

/// F1 opens and closes it.
pub fn handle_key(ctx: &egui::Context) {
    if ctx.input(|i| i.key_pressed(egui::Key::F1)) {
        let open = is_open(ctx);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(OPEN), !open));
    }
}

pub fn is_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::new(OPEN)).unwrap_or(false))
}

fn when(secs: &str, date_format: &str) -> Option<String> {
    let secs: u64 = secs.parse().ok().filter(|s| *s > 0)?;
    Some(crate::model::format_mtime(Some(UNIX_EPOCH + Duration::from_secs(secs)), date_format))
}

pub fn show(ctx: &egui::Context, theme: &crate::browser::Theme, date_format: &str, own: &std::collections::BTreeMap<String, Vec<String>>) {
    if !is_open(ctx) {
        return;
    }
    let resp = egui::Modal::new(egui::Id::new("help")).show(ctx, |ui| {
        ui.set_max_width(560.0);
        // The window is drawn in egui's own look, like every menu: its dark look on a dark
        // theme, where the strong text is white whatever the theme's text, and the look made
        // from the palette on a light one (`vanta_ui::theme::visuals`).
        let text = ui.visuals().strong_text_color();
        ui.heading(egui::RichText::new("Vanta Explorer").color(theme.accent_text));
        // A release is built from a tarball without git, and there the version is all there is.
        let mut version = env!("CARGO_PKG_VERSION").to_string();
        if !COMMIT.is_empty() {
            version.push_str(&format!(" (commit {COMMIT}"));
            if let Some(t) = when(COMMIT_TIME, date_format) {
                version.push_str(&format!(", from {t}"));
            }
            version.push(')');
        }
        ui.label(egui::RichText::new(version).color(text.gamma_multiply(0.7)));
        if let Some(t) = when(BUILT, date_format) {
            ui.label(egui::RichText::new(format!("Built and installed {t}")).color(text.gamma_multiply(0.7)));
        }
        ui.hyperlink_to(HOME.trim_start_matches("https://"), HOME).on_hover_text("Open in the browser: news, and where to report a problem");
        ui.add_space(8.0);
        egui::ScrollArea::vertical().max_height(ctx.content_rect().height() * 0.7).show(ui, |ui| {
            // The keys of one's own first: they go before what is listed below.
            if !own.is_empty() {
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Your own keys").color(theme.accent_text).strong());
                egui::Grid::new("help-own-keys").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
                    for (label, keys) in own {
                        let keys: Vec<String> = keys.iter().filter_map(|k| crate::keys::Chord::parse(k)).map(crate::keys::Chord::text).collect();
                        let shown = if keys.is_empty() { "none".to_string() } else { keys.join(", ") };
                        ui.label(egui::RichText::new(shown).color(text));
                        ui.label(egui::RichText::new(label).color(text.gamma_multiply(0.75)));
                        ui.end_row();
                    }
                });
                ui.label(egui::RichText::new("They take the place of the commands' own keys below. Set them in Settings, under Keys.").color(text.gamma_multiply(0.5)));
            }
            for (title, keys) in GROUPS {
                ui.add_space(6.0);
                ui.label(egui::RichText::new(*title).color(theme.accent_text).strong());
                egui::Grid::new(title).num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
                    for (key, what) in *keys {
                        ui.label(egui::RichText::new(*key).color(text));
                        ui.label(egui::RichText::new(*what).color(text.gamma_multiply(0.75)));
                        ui.end_row();
                    }
                });
            }
        });
        ui.add_space(8.0);
        ui.label(egui::RichText::new("F1 or Escape closes this.").color(text.gamma_multiply(0.5)));
    });
    if resp.should_close() {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(OPEN), false));
    }
}

#[cfg(test)]
mod tests {
    /// Every command in the palette with a key is in this window, under the key it shows.
    #[test]
    fn palette_keys_are_listed() {
        for c in crate::palette::COMMANDS.iter().filter(|c| !c.keys.is_empty()) {
            let listed = super::GROUPS.iter().flat_map(|(_, rows)| rows.iter()).any(|(keys, _)| keys.split(", ").any(|k| k == c.keys));
            assert!(listed, "{} ({}) is not in F1", c.label, c.keys);
        }
    }
}
