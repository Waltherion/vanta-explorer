//! Writing Explorer's settings: the settings window changes one option at a time in
//! `explorer.local.jsonc` (`vanta_config::edit`), the rest of the file as it was. Written beside
//! it and moved over it, so it is never half written; the file as it was before the first change
//! of a session is kept as `explorer.local.jsonc.bak`. What is written is read back the way the
//! app reads it before it replaces anything.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use crate::settings::{ColumnWidths, DarkPages, Settings, ViewPer};

/// Set once a change is written, for the files to be read again at once (`config::Watcher`).
static WRITTEN: AtomicBool = AtomicBool::new(false);
static BACKED_UP: AtomicBool = AtomicBool::new(false);

/// Whether a change was written that the files have not been read again for.
pub fn written() -> bool {
    WRITTEN.load(Ordering::Relaxed)
}

pub fn take_written() -> bool {
    WRITTEN.swap(false, Ordering::Relaxed)
}

/// The settings as they are written in the file, by key.
pub fn to_json(s: &Settings) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("dateFormat".into(), json!(s.date_format));
    m.insert("terminal".into(), json!(s.terminal));
    m.insert("terminalArgs".into(), json!(s.terminal_args));
    m.insert("iconThemes".into(), json!(s.icon_themes));
    m.insert("keepDates".into(), json!(s.keep_dates));
    m.insert("trashMaxAge".into(), json!(s.trash_max_age));
    m.insert("foldersFirst".into(), json!(s.folders_first));
    m.insert(
        "darkPages".into(),
        json!(match s.dark_pages {
            DarkPages::Off => "off",
            DarkPages::Documents => "documents",
            DarkPages::All => "all",
        }),
    );
    m.insert("viewPer".into(), json!(if s.view_per == ViewPer::Pane { "pane" } else { "folder" }));
    m.insert("numberLocale".into(), json!(s.number_locale));
    m.insert("animations".into(), json!(s.animations));
    m.insert("columns".into(), json!(s.columns.iter().map(|c| c.id()).collect::<Vec<_>>()));
    m.insert("folderSizes".into(), json!(s.folder_sizes));
    m.insert("columnWidths".into(), json!(if s.column_widths == ColumnWidths::Manual { "manual" } else { "auto" }));
    m.insert("nameFills".into(), json!(s.name_fills));
    m.insert("freezeName".into(), json!(s.freeze_name));
    m.insert("alternatingRows".into(), json!(s.alternating_rows));
    m.insert("actions".into(), serde_json::to_value(&s.actions).unwrap_or_else(|_| json!([])));
    m.insert(
        "keys".into(),
        Value::Object(
            s.keys
                .iter()
                .map(|(name, keys)| {
                    let v = match keys.as_slice() {
                        [] => json!(""),
                        [one] => json!(one),
                        many => json!(many),
                    };
                    (name.clone(), v)
                })
                .collect(),
        ),
    );
    m
}

fn path() -> PathBuf {
    let p = vanta_config::layers::files("explorer").local;
    // A link (a dotfiles repository) is written through, not replaced by a file.
    std::fs::canonicalize(&p).unwrap_or(p)
}

/// Sets `key` to `value` in the file; to its default, it is commented out again.
pub fn write(key: &str, value: &Value) -> Result<()> {
    let path = path();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => crate::config::DEFAULT_LOCAL.to_string(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let out = change(&text, key, value)?;
    if out == text {
        return Ok(());
    }
    if !BACKED_UP.swap(true, Ordering::Relaxed) && path.exists() {
        let mut bak = path.clone().into_os_string();
        bak.push(".bak");
        std::fs::copy(&path, &bak).context("keeping a copy of the file")?;
    }
    let mut tmp = path.clone().into_os_string();
    tmp.push(".new");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, &out).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))?;
    WRITTEN.store(true, Ordering::Relaxed);
    Ok(())
}

/// `text` with `key` changed, read back as the app reads it.
pub fn change(text: &str, key: &str, value: &Value) -> Result<String> {
    let default = to_json(&Settings::default()).remove(key).context("not a setting")?;
    let out = if *value == default { vanta_config::edit::unset(text, key, &default)? } else { vanta_config::edit::set(text, key, value)? };
    let parsed = vanta_config::jsonc::parse(&out)?;
    let read: Settings = serde_json::from_value(parsed).context("the settings would not read")?;
    if to_json(&read).get(key) != Some(value) {
        bail!("{key} would not read back as set");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every setting can be changed in the file written on first run, and back.
    #[test]
    fn every_setting_goes_in_and_back_out() {
        let first = crate::config::DEFAULT_LOCAL;
        let changed = json!({
            "dateFormat": "%d-%m-%Y", "terminal": "kitty", "terminalArgs": ["--directory", "{dir}"],
            "iconThemes": ["breeze-dark", "hicolor"], "keepDates": false, "trashMaxAge": 30,
            "foldersFirst": false, "darkPages": "all", "viewPer": "pane", "numberLocale": "da_DK",
            "animations": false, "columns": ["git", "type"], "folderSizes": true, "columnWidths": "manual",
            "nameFills": true, "freezeName": true, "alternatingRows": false,
            "actions": [{ "name": "A", "command": ["a", "{file}"], "on": ["jpg"] }, { "name": "B", "command": "b {files}" }],
            "keys": { "Close tab": ["Ctrl+W", "Ctrl+F4"], "Split side by side": "", "A": "Alt+A" },
        });
        let mut text = first.to_string();
        for (k, v) in changed.as_object().unwrap() {
            text = change(&text, k, v).unwrap_or_else(|e| panic!("{k}: {e}"));
        }
        let read: Settings = serde_json::from_value(vanta_config::jsonc::parse(&text).unwrap()).unwrap();
        assert_eq!(Value::Object(to_json(&read)), changed);
        for (k, v) in to_json(&Settings::default()) {
            text = change(&text, &k, &v).unwrap_or_else(|e| panic!("{k}: {e}"));
        }
        assert_eq!(text, first, "back to the defaults, the file is as it was written");
    }
}

