//! Behavior preferences: date format, terminal, icon themes. They belong to the machine, so
//! they are written in `explorer.local.jsonc`, which a theme switch never touches (the defaults
//! with their comments are in `config::DEFAULT_LOCAL`), and read from the same layered files as
//! the appearance.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub date_format: String,
    /// Program for "Open Terminal Here".
    pub terminal: String,
    /// Its arguments; "{dir}" is substituted with the folder.
    pub terminal_args: Vec<String>,
    /// Icon themes to look in, best first.
    pub icon_themes: Vec<String>,
    /// A copy keeps the original's modification time (as `cp -a`, Dolphin and Nautilus do);
    /// false: a copy is dated when it was made.
    pub keep_dates: bool,
    /// Days after which what is in the trash is deleted for good (`trash_age`); 0: never.
    #[serde(deserialize_with = "days")]
    pub trash_max_age: u32,
    /// Folders sort before files, whatever the column; false: in among them.
    pub folders_first: bool,
    /// Document pages shown dark on a dark theme.
    #[serde(deserialize_with = "dark_pages")]
    pub dark_pages: DarkPages,
    /// Whether list, tree or grid and its size belong to the folder or to the pane.
    #[serde(deserialize_with = "view_per")]
    pub view_per: ViewPer,
    /// The locale numbers in sheets are written for (`da_DK`); empty: the system's.
    pub number_locale: String,
    /// Motion that shows where you went (`browser::slide_list`).
    pub animations: bool,
    /// More columns in the list, after Modified (`columns::Column`), as written in the file.
    #[serde(deserialize_with = "columns")]
    pub columns: Vec<crate::columns::Column>,
    /// Folders' sizes in the Size column, added up in the background.
    pub folder_sizes: bool,
    /// Columns as narrow as each folder's contents let them be, or as wide as they are dragged.
    #[serde(deserialize_with = "column_widths")]
    pub column_widths: ColumnWidths,
    /// With automatic widths: Name as narrow as its names let it be, the other columns right
    /// after it, so a row is easy to follow to its size and date; true: Name takes the room
    /// left, the other columns at the right edge.
    pub name_fills: bool,
    /// Name stays where it is when the list scrolls sideways, the other columns passing under
    /// it, as Excel's frozen first column. Off, as in Windows Explorer, Finder and Dolphin.
    pub freeze_name: bool,
    /// Tint every second row in the list view so a wide row is easier to follow across columns.
    pub alternating_rows: bool,
    /// Actions of one's own in the right-click menu (`actions`).
    #[serde(deserialize_with = "custom_actions")]
    pub actions: Vec<crate::actions::CustomAction>,
    /// Keys of one's own (`keys`): a palette command's or an action's name, and its keys; none
    /// takes its key away (`keys::Bindings`).
    #[serde(deserialize_with = "own_keys")]
    pub keys: std::collections::BTreeMap<String, Vec<String>>,
}

/// `"Close tab": "Ctrl+F4"`, `["Ctrl+W", "Ctrl+F4"]`, or `""` for none. One written wrong is
/// left out with a warning.
fn own_keys<'de, D: serde::Deserializer<'de>>(d: D) -> Result<std::collections::BTreeMap<String, Vec<String>>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let Some(map) = v.as_object() else {
        if !v.is_null() {
            log::warn!("settings: keys is not an object of names and keys; none");
        }
        return Ok(Default::default());
    };
    let mut out = std::collections::BTreeMap::new();
    for (name, keys) in map {
        let list: Option<Vec<String>> = match keys {
            serde_json::Value::String(k) if k.trim().is_empty() => Some(Vec::new()),
            serde_json::Value::String(k) => Some(vec![k.clone()]),
            serde_json::Value::Array(a) => a.iter().map(|k| k.as_str().map(String::from)).collect(),
            _ => None,
        };
        match list {
            Some(list) => {
                out.insert(name.clone(), list.into_iter().filter(|k| !k.trim().is_empty()).collect());
            }
            None => log::warn!("settings: keys for {name} is not a key or a list of keys; left out"),
        }
    }
    Ok(out)
}

/// One action written wrong is left out with a warning, not every setting with it.
fn custom_actions<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<crate::actions::CustomAction>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let Some(list) = v.as_array() else {
        if !v.is_null() {
            log::warn!("settings: actions is not a list; none");
        }
        return Ok(Vec::new());
    };
    Ok(list
        .iter()
        .filter_map(|a| match serde_json::from_value::<crate::actions::CustomAction>(a.clone()) {
            Ok(a) if !a.name.trim().is_empty() => Some(a),
            Ok(_) => {
                log::warn!("settings: an action has no name; left out");
                None
            }
            Err(e) => {
                log::warn!("settings: action {a}: {e}; left out");
                None
            }
        })
        .collect())
}

/// A number of days. Anything else is 0, which deletes nothing.
fn days<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or_else(|| {
        if !v.is_null() {
            log::warn!("settings: trashMaxAge {v} is not a number of days; off");
        }
        0
    }))
}

/// How wide the list's columns are (`columnWidths`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum ColumnWidths {
    /// Each as narrow as what the folder shows in it lets it be, Name taking the room left;
    /// one dragged keeps its width in that folder.
    #[default]
    Auto,
    /// As wide as they are dragged, in every folder.
    Manual,
}

fn column_widths<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ColumnWidths, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v.as_str() {
        Some("auto") => ColumnWidths::Auto,
        Some("manual") => ColumnWidths::Manual,
        None if v.is_null() => ColumnWidths::Auto,
        _ => {
            log::warn!("settings: columnWidths {v} is not \"auto\" or \"manual\"; auto");
            ColumnWidths::Auto
        }
    })
}

fn columns<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<crate::columns::Column>, D::Error> {
    let v = Vec::<String>::deserialize(d).unwrap_or_default();
    let mut out = Vec::new();
    for id in v {
        match crate::columns::Column::parse(&id) {
            Some(c) if !out.contains(&c) => out.push(c),
            Some(_) => {}
            None => log::warn!("settings: column \"{id}\" is not one there is; left out"),
        }
    }
    Ok(out)
}

/// What the view (list, tree or grid, and how large) is remembered for.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum ViewPer {
    /// Each folder keeps its own; see `views`.
    #[default]
    Folder,
    /// The pane keeps one, whatever folder it shows.
    Pane,
}

fn view_per<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ViewPer, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v.as_str() {
        Some("folder") => ViewPer::Folder,
        Some("pane") => ViewPer::Pane,
        None if v.is_null() => ViewPer::Folder,
        _ => {
            log::warn!("settings: viewPer {v} is not \"folder\" or \"pane\"; folder");
            ViewPer::Folder
        }
    })
}

/// Which previews of documents are drawn dark, with light text, when the theme is dark.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum DarkPages {
    #[default]
    Off,
    /// Word and Writer documents, which are drawn by us: their pictures stay as they are.
    Documents,
    /// PDFs too, whose pages are pictures: everything on them is turned, photos included.
    All,
}

impl DarkPages {
    /// Whether a preview is drawn dark: `rendered` for a page that is a picture (a PDF's).
    pub fn applies(self, rendered: bool, dark_theme: bool) -> bool {
        dark_theme && (self == DarkPages::All || (self == DarkPages::Documents && !rendered))
    }
}

/// A word the setting does not know is left off, rather than losing every other setting.
fn dark_pages<'de, D: serde::Deserializer<'de>>(d: D) -> Result<DarkPages, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v.as_str() {
        Some("documents") => DarkPages::Documents,
        Some("all") => DarkPages::All,
        Some("off") => DarkPages::Off,
        None if v.is_null() => DarkPages::Off,
        _ => {
            log::warn!("settings: darkPages {v} is not \"off\", \"documents\" or \"all\"; off");
            DarkPages::Off
        }
    })
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            date_format: "%Y-%m-%d %H:%M".into(),
            terminal: String::new(),
            terminal_args: Vec::new(),
            icon_themes: Vec::new(),
            keep_dates: true,
            trash_max_age: 0,
            folders_first: true,
            dark_pages: DarkPages::Off,
            view_per: ViewPer::Folder,
            number_locale: String::new(),
            animations: true,
            columns: vec![crate::columns::Column::Type],
            folder_sizes: false,
            column_widths: ColumnWidths::Auto,
            name_fills: false,
            freeze_name: false,
            alternating_rows: true,
            actions: Vec::new(),
            keys: Default::default(),
        }
    }
}

impl Settings {
    /// The terminal for "Open Terminal Here" and its arguments, `{dir}` still in them: the
    /// configured one, else `$TERMINAL` or the first known terminal installed, with the flag
    /// that terminal takes for a starting folder.
    pub fn terminal_command(&self) -> Option<(String, Vec<String>)> {
        if !self.terminal.trim().is_empty() {
            return Some((self.terminal.clone(), self.terminal_args.clone()));
        }
        let program = vanta_config::terminal::program()?;
        let name = std::path::Path::new(&program).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let args: &[&str] = match name.as_str() {
            _ if !self.terminal_args.is_empty() => &[],
            "kitty" => &["--directory", "{dir}"],
            "foot" | "alacritty" | "gnome-terminal" => &["--working-directory", "{dir}"],
            "ghostty" => &["--working-directory={dir}"],
            "wezterm" => &["start", "--cwd", "{dir}"],
            "konsole" => &["--workdir", "{dir}"],
            _ => &[],
        };
        let args = if self.terminal_args.is_empty() { args.iter().map(|a| a.to_string()).collect() } else { self.terminal_args.clone() };
        Some((program, args))
    }

    /// The preferences from the layered files, defaults for whatever they leave out.
    pub fn from_value(v: &serde_json::Value) -> Self {
        serde_json::from_value(v.clone()).unwrap_or_else(|e| {
            log::warn!("settings: {e}; using defaults");
            Settings::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written verbatim on first run: if it does not parse, the app is broken for everyone
    /// who never touched it.
    #[test]
    fn default_settings_parse() {
        let s = Settings::from_value(&vanta_config::jsonc::parse(&vanta_config::jsonc::uncommented(crate::config::DEFAULT_LOCAL)).expect("DEFAULT_LOCAL must parse"));
        assert_eq!(s.terminal, "", "found on the machine, not named");
        assert!(s.icon_themes.is_empty(), "the desktop's own icon theme");
    }

    /// Older settings files predate the terminal keys; they must keep loading.
    #[test]
    fn missing_keys_fall_back_to_defaults() {
        let s = Settings::from_value(&vanta_config::jsonc::parse(r##"{ "dateFormat": "%Y", "color": { "text": "#fff" } }"##).unwrap());
        assert_eq!(s.date_format, "%Y");
        assert_eq!(s.terminal, "");

        let named = Settings { terminal: "foot".into(), terminal_args: vec!["-D".into(), "{dir}".into()], ..Default::default() };
        assert_eq!(named.terminal_command(), Some(("foot".to_string(), vec!["-D".to_string(), "{dir}".to_string()])), "a named terminal is taken as written");
    }

    /// The files written on first run set nothing: every option in them is commented out with
    /// its built-in default, so they show what can be turned and what it is now. Turned on all
    /// together they must give exactly what the app has with nothing set, or a file would show
    /// a default the app does not have. EXAMPLES are the options with no value of their own
    /// until set, which the file shows with an example.
    #[test]
    fn every_commented_option_is_the_default() {
        const EXAMPLES: &[&str] = &[];
        let on = |t: &str| vanta_config::jsonc::parse(&vanta_config::jsonc::uncommented(t)).unwrap();
        let mut v = on(crate::config::DEFAULT_LOCAL);
        
        for path in EXAMPLES {
            vanta_config::jsonc::remove(&mut v, path);
        }
        assert_eq!(format!("{:?}", Settings::from_value(&v)), format!("{:?}", Settings::from_value(&serde_json::json!({}))));
    }
}
