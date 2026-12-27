//! Explorer windows finding each other, so a tab can move from one to another. Each window (not
//! the chooser) answers on `$XDG_RUNTIME_DIR/vantaexplorer-<pid>.sock` (`vanta_config::ctl`):
//!
//! - `folder`: the folder its active tab shows, for "Move tab to..." to name it by;
//! - `tab <x> <y> <path>`: opens `path` in a new tab where a tab dropped at x, y (window
//!   coordinates) would go, or with `-` for x and y at the end of the active pane;
//! - `do <json>`: an `Order` from `vantaexplorer ctl` (`ctl`).
//!
//! A tab dragged out of a window and let go over another Explorer window goes there. Which
//! window that is comes from Hyprland: where the cursor is, and the windows on the workspaces
//! shown.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use vanta_config::ctl;

/// How long a question to Hyprland may take, asked while a tab is dragged.
const HYPR_LIMIT: Duration = Duration::from_millis(40);
/// The same, asked where nobody waits for a frame.
const HYPR_ANSWER: Duration = Duration::from_secs(1);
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
    Do(Order),
}

/// What `vantaexplorer ctl` has a window do. All paths are whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Order {
    /// Show a file or folder in its own folder, marked.
    Reveal(PathBuf),
    /// Go to a folder, in the tab shown or a new one.
    Open { path: PathBuf, tab: bool },
    /// Mark these in the folder shown.
    Select(Vec<PathBuf>),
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
    if let Some(order) = line.strip_prefix("do ") {
        return serde_json::from_str(order).ok().map(Asked::Do);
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
        // On a thread: this one draws.
        let _ = std::thread::Builder::new().name("vx-focus".into()).spawn(move || bring_forward(pid));
    }
    ok
}

/// Gives the window of process `pid` the keys, on whatever workspace it is.
fn bring_forward(pid: u32) {
    let Some(clients) = vanta_config::hypr::request_json("j/clients", HYPR_ANSWER) else { return };
    let ours = |c: &&serde_json::Value| c["pid"].as_i64() == Some(pid.into());
    let Some(address) = clients.as_array().and_then(|all| all.iter().find(ours)).and_then(|c| c["address"].as_str()) else { return };
    let _ = vanta_config::dispatch::run("vantaexplorer", &vanta_config::dispatch::Dispatch::FocusWindow(address.into()));
}

/// Has the window of process `pid` carry `order` out, and brings it forward when it goes
/// somewhere else. None: it did not answer.
pub fn order(pid: u32, order: &Order) -> Option<Result<(), String>> {
    let line = match serde_json::to_string(order) {
        Ok(json) => format!("do {json}"),
        Err(e) => return Some(Err(e.to_string())),
    };
    let reply = ctl::send(&name(pid), &line).ok().filter(|r| !r.is_empty())?;
    if reply != "ok" {
        return Some(Err(reply.trim_start_matches("error: ").to_string()));
    }
    if !matches!(order, Order::Select(_)) {
        bring_forward(pid);
    }
    Some(Ok(()))
}

/// Every process that may have an Explorer window open, the one used last first. File choosers
/// can be among them; they do not answer.
pub fn by_use() -> Vec<u32> {
    let clients = vanta_config::hypr::request_json("j/clients", HYPR_ANSWER).unwrap_or_default();
    let mut all = used_last_first(&clients);
    // Without Hyprland's word for it, whoever has a socket.
    for pid in sockets() {
        if !all.contains(&pid) {
            all.push(pid);
        }
    }
    all
}

fn used_last_first(clients: &serde_json::Value) -> Vec<u32> {
    let mut found: Vec<(i64, u32)> = clients
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["class"].as_str() == Some("vantaexplorer"))
        .filter_map(|c| Some((c["focusHistoryID"].as_i64().unwrap_or(i64::MAX), u32::try_from(c["pid"].as_i64()?).ok()?)))
        .collect();
    found.sort_unstable();
    found.into_iter().map(|(_, pid)| pid).collect()
}

/// The processes with a window socket. What a window that was killed left is cleared away.
fn sockets() -> Vec<u32> {
    let Ok(rd) = std::fs::read_dir(vanta_config::paths::runtime_dir()) else { return Vec::new() };
    let pid_of = |file: &std::ffi::OsStr| file.to_str()?.strip_prefix("vantaexplorer-")?.strip_suffix(".sock")?.parse::<u32>().ok();
    rd.flatten()
        .filter_map(|e| Some((pid_of(&e.file_name())?, e.path())))
        .filter(|(pid, path)| {
            let alive = Path::new("/proc").join(pid.to_string()).exists();
            if !alive {
                let _ = std::fs::remove_file(path);
            }
            alive
        })
        .map(|(pid, _)| pid)
        .collect()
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
    let mut out: Vec<(u32, PathBuf)> = sockets()
        .into_iter()
        .filter(|pid| *pid != me)
        .filter_map(|pid| {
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
        let order = Order::Select(vec!["/a/two\nlines".into(), "/æ \"b\"".into()]);
        let line = format!("do {}", serde_json::to_string(&order).unwrap());
        assert!(!line.contains('\n'), "a request is one line");
        assert!(matches!(parse(&line), Some(Asked::Do(o)) if o == order));
        assert!(parse("do {\"dance\":1}").is_none());
    }

    #[test]
    fn the_window_used_last_is_asked_first() {
        let clients = json!([
            { "class": "vantaexplorer", "pid": 10, "focusHistoryID": 4 },
            { "class": "kitty", "pid": 11, "focusHistoryID": 0 },
            { "class": "vantaexplorer", "pid": 12, "focusHistoryID": 2 },
        ]);
        assert_eq!(used_last_first(&clients), [12, 10]);
        assert!(used_last_first(&serde_json::Value::Null).is_empty());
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
