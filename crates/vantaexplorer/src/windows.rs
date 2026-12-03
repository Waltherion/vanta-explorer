//! Explorer windows finding each other, so a tab can move from one to another. Each window (not
//! the chooser) answers on `$XDG_RUNTIME_DIR/vantaexplorer-<pid>.sock` (`vanta_config::ctl`):
//!
//! - `folder`: the folder its active tab shows, for "Move tab to..." to name it by;
//! - `tab <x> <y> <path>`: opens `path` in a new tab where a tab dropped at x, y (window
//!   coordinates) would go, or with `-` for x and y at the end of the active pane.
//!
//! A tab dragged out of a window and let go over another Explorer window goes there. Which
//! window that is comes from Hyprland: where the cursor is, and the windows on the workspaces
//! shown.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use vanta_config::ctl;

/// How long a question to Hyprland may take, asked while a tab is dragged.
const HYPR_LIMIT: Duration = Duration::from_millis(40);
/// How long the list of other windows is good for.
const OTHERS_FOR: Duration = Duration::from_secs(1);

/// Another window's process, and a point in that window.
pub type Under = Option<(u32, (f32, f32))>;
/// The other windows: process and the folder shown.
type Others = Vec<(u32, PathBuf)>;

fn name(pid: u32) -> String {
    format!("vantaexplorer-{pid}")
}

/// This window's end: what the others ask it.
pub struct Listener {
    server: Option<ctl::Server>,
}

/// What another window asked.
pub enum Asked {
    Folder,
    /// A tab to open, dropped at this point of the window (None: at the end of the active pane).
    Tab { at: Option<(f32, f32)>, path: PathBuf },
}

impl Listener {
    pub fn new() -> Self {
        let server = match ctl::Server::bind(&name(std::process::id())) {
            Ok(s) => Some(s),
            Err(e) => {
                log::warn!("windows: no socket, tabs cannot come in from other windows: {e:#}");
                None
            }
        };
        Self { server }
    }

    /// The next question from another window, with what it asked; answer with `reply`.
    pub fn poll(&self) -> Option<(ctl::Request, Option<Asked>)> {
        let req = self.server.as_ref()?.poll()?;
        let asked = parse(&req.line);
        Some((req, asked))
    }
}

fn parse(line: &str) -> Option<Asked> {
    if line == "folder" {
        return Some(Asked::Folder);
    }
    let mut parts = line.splitn(4, ' ');
    if parts.next()? != "tab" {
        return None;
    }
    let (x, y, path) = (parts.next()?, parts.next()?, parts.next()?);
    let at = match (x.parse::<f32>(), y.parse::<f32>()) {
        (Ok(x), Ok(y)) => Some((x, y)),
        _ => None,
    };
    Some(Asked::Tab { at, path: PathBuf::from(path) })
}

fn tab_line(at: Option<(f32, f32)>, path: &Path) -> Option<String> {
    let path = path.to_str().filter(|p| !p.contains('\n'))?;
    Some(match at {
        Some((x, y)) => format!("tab {x} {y} {path}"),
        None => format!("tab - - {path}"),
    })
}

/// Opens `path` in a new tab of the window of process `pid`, where a tab dropped at `at` would
/// go, and brings that window forward. False when it did not answer.
pub fn send_tab(pid: u32, at: Option<(f32, f32)>, path: &Path) -> bool {
    let Some(line) = tab_line(at, path) else { return false };
    let ok = ctl::send(&name(pid), &line).is_ok_and(|r| r == "ok");
    if ok {
        let _ = vanta_config::hypr::request(&format!("dispatch focuswindow pid:{pid}"), HYPR_LIMIT);
    }
    ok
}

/// The other Explorer windows that answer, with the folder each shows, as last found. Found
/// again on a thread of its own when older than `OTHERS_FOR`, and `ctx` drawn again then.
pub fn others(ctx: &egui::Context) -> Vec<(u32, PathBuf)> {
    static FOUND: Mutex<Option<(Instant, Others)>> = Mutex::new(None);
    static LOOKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let (stale, list) = match &*FOUND.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((at, list)) => (at.elapsed() >= OTHERS_FOR, list.clone()),
        None => (true, Vec::new()),
    };
    if stale && !LOOKING.swap(true, std::sync::atomic::Ordering::AcqRel) {
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new().name("vx-windows".into()).spawn(move || {
            let found = find_others();
            *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), found));
            LOOKING.store(false, std::sync::atomic::Ordering::Release);
            ctx.request_repaint();
        });
    }
    list
}

fn find_others() -> Vec<(u32, PathBuf)> {
    let me = std::process::id();
    let Ok(rd) = std::fs::read_dir(vanta_config::paths::runtime_dir()) else { return Vec::new() };
    let mut out: Vec<(u32, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let file = e.file_name();
            let pid: u32 = file.to_str()?.strip_prefix("vantaexplorer-")?.strip_suffix(".sock")?.parse().ok()?;
            if pid == me {
                return None;
            }
            let folder = ctl::send(&name(pid), "folder").ok().filter(|f| !f.is_empty() && !f.starts_with("error"))?;
            Some((pid, PathBuf::from(folder)))
        })
        .collect();
    out.sort_by_key(|(pid, _)| *pid);
    out
}

/// The other Explorer window under the cursor, and where in it the cursor is, in its own
/// coordinates. Only windows on a workspace that is shown count, and of those over each other
/// the one used last.
pub fn under_cursor() -> Under {
    let cursor = vanta_config::hypr::request_json("j/cursorpos", HYPR_LIMIT)?;
    let monitors = vanta_config::hypr::request_json("j/monitors", HYPR_LIMIT)?;
    let clients = vanta_config::hypr::request_json("j/clients", HYPR_LIMIT)?;
    pick(&cursor, &monitors, &clients, std::process::id())
}

fn pick(cursor: &serde_json::Value, monitors: &serde_json::Value, clients: &serde_json::Value, me: u32) -> Under {
    let (cx, cy) = (cursor["x"].as_f64()?, cursor["y"].as_f64()?);
    let shown: Vec<i64> = monitors
        .as_array()?
        .iter()
        .flat_map(|m| [m["activeWorkspace"]["id"].as_i64(), m["specialWorkspace"]["id"].as_i64().filter(|&id| id != 0)])
        .flatten()
        .collect();
    clients
        .as_array()?
        .iter()
        .filter(|c| c["class"].as_str() == Some("vantaexplorer") && c["mapped"].as_bool() != Some(false) && c["hidden"].as_bool() != Some(true))
        .filter(|c| c["workspace"]["id"].as_i64().is_some_and(|id| shown.contains(&id)))
        .filter_map(|c| {
            let pid = u32::try_from(c["pid"].as_i64()?).ok()?;
            let (x, y) = (c["at"][0].as_f64()?, c["at"][1].as_f64()?);
            let (w, h) = (c["size"][0].as_f64()?, c["size"][1].as_f64()?);
            let inside = cx >= x && cx < x + w && cy >= y && cy < y + h;
            (pid != me && inside).then(|| (c["focusHistoryID"].as_i64().unwrap_or(i64::MAX), pid, ((cx - x) as f32, (cy - y) as f32)))
        })
        .min_by_key(|(order, _, _)| *order)
        .map(|(_, pid, at)| (pid, at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lines_go_both_ways() {
        let line = tab_line(Some((12.5, 40.0)), Path::new("/home/u/Mine billeder")).unwrap();
        match parse(&line) {
            Some(Asked::Tab { at, path }) => {
                assert_eq!(at, Some((12.5, 40.0)));
                assert_eq!(path, Path::new("/home/u/Mine billeder"));
            }
            _ => panic!("{line}"),
        }
        assert!(matches!(parse(&tab_line(None, Path::new("/a")).unwrap()), Some(Asked::Tab { at: None, .. })));
        assert!(matches!(parse("folder"), Some(Asked::Folder)));
        assert!(parse("nonsense").is_none());
    }

    #[test]
    fn the_window_under_the_cursor_on_a_shown_workspace() {
        let monitors = json!([{ "activeWorkspace": { "id": 1 }, "specialWorkspace": { "id": 0 } }]);
        let window = |pid: i64, ws: i64, x: f64, order: i64| {
            json!({ "class": "vantaexplorer", "pid": pid, "workspace": { "id": ws }, "at": [x, 0.0], "size": [500.0, 400.0], "mapped": true, "hidden": false, "focusHistoryID": order })
        };
        let clients = json!([window(10, 1, 0.0, 3), window(11, 1, 100.0, 1), window(12, 2, 0.0, 0), window(13, 1, 0.0, 0)]);
        let cursor = json!({ "x": 150.0, "y": 20.0 });
        // 13 is this window; 12 is on a workspace not shown; of 10 and 11, 11 was used last.
        assert_eq!(pick(&cursor, &monitors, &clients, 13), Some((11, (50.0, 20.0))));
        assert_eq!(pick(&json!({ "x": 900.0, "y": 20.0 }), &monitors, &clients, 13), None);
    }
}
