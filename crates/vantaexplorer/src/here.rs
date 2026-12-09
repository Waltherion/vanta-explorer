//! `vantaexplorer --here`: the folder the terminal in front is in, for a key that opens Explorer
//! where you are working.
//!
//! Hyprland says which process owns the active window. A terminal's own folder is where it was
//! started, not where you have gone since, so the answer is the shell running inside it: the
//! deepest one under the window's process, the newest when there are several (a terminal with
//! tabs, or one process for all its windows). A window with no shell under it leaves the deepest
//! process it started, and a window with nothing under it (not a terminal) has no answer.

use std::path::{Path, PathBuf};

/// The folder of the shell in the active window, or `None`: no Hyprland, or not a terminal.
pub fn folder() -> Option<PathBuf> {
    let window = vanta_config::hypr::request_json("j/activewindow", std::time::Duration::from_millis(500))?;
    let pid = u32::try_from(window.get("pid")?.as_i64()?).ok().filter(|p| *p > 1)?;
    let shells = shell_names();
    let ranked = ranked(pid, &children, &|p| Proc { shell: comm(p).is_some_and(|c| shells.contains(&c)), start: start_time(p) });
    let any_shell = ranked.first().is_some_and(|&p| comm(p).is_some_and(|c| shells.contains(&c)));
    ranked.into_iter().find_map(|p| {
        let dir = std::fs::read_link(format!("/proc/{p}/cwd")).ok().filter(|d| d.is_dir())?;
        // A program started by the compositor sits in /, which is no answer; a shell in / is
        // where you are.
        (any_shell || dir != Path::new("/")).then_some(dir)
    })
}

/// What the choice needs to know of a process.
#[derive(Clone, Copy)]
struct Proc {
    shell: bool,
    /// When it started, in clock ticks since boot: larger is newer.
    start: u64,
}

/// The processes under `root` in the order they are tried: the shells, deepest first and the
/// newest among equally deep ones; without a shell, every process the same way. `root` itself is
/// never among them, so a window with nothing under it has no answer. Each process's cwd is tried
/// in turn, so one that cannot be read (a root shell after `sudo -s`) gives way to the next.
fn ranked(root: u32, children: &dyn Fn(u32) -> Vec<u32>, info: &dyn Fn(u32) -> Proc) -> Vec<u32> {
    let mut found: Vec<(u32, usize, Proc)> = Vec::new();
    let mut stack: Vec<(u32, usize)> = children(root).into_iter().map(|c| (c, 1)).collect();
    let mut seen = std::collections::HashSet::from([root]);
    while let Some((pid, depth)) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        found.push((pid, depth, info(pid)));
        stack.extend(children(pid).into_iter().map(|c| (c, depth + 1)));
    }
    if found.iter().any(|f| f.2.shell) {
        found.retain(|f| f.2.shell);
    }
    found.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.start.cmp(&a.2.start)));
    found.into_iter().map(|f| f.0).collect()
}

/// A process's children, from every one of its threads (`/proc/<pid>/task/*/children`).
fn children(pid: u32) -> Vec<u32> {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else { return Vec::new() };
    tasks
        .flatten()
        .filter_map(|t| std::fs::read_to_string(t.path().join("children")).ok())
        .flat_map(|text| text.split_whitespace().filter_map(|c| c.parse().ok()).collect::<Vec<u32>>())
        .collect()
}

/// The program's name as the kernel keeps it (`/proc/<pid>/comm`).
fn comm(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|c| c.trim_end().to_string())
}

/// When the process started: field 22 of `/proc/<pid>/stat`, counted after the name, which is in
/// parentheses and may itself hold spaces and parentheses.
fn start_time(pid: u32) -> u64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(19)?.parse().ok()).unwrap_or(0)
}

/// The names shells run under: the usual ones, and whatever `/etc/shells` lists.
fn shell_names() -> Vec<String> {
    let mut names: Vec<String> = ["sh", "bash", "zsh", "fish", "dash", "ksh", "mksh", "tcsh", "csh", "nu", "xonsh", "elvish", "yash", "oksh"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    for line in listed.lines().map(str::trim).filter(|l| l.starts_with('/')) {
        if let Some(name) = Path::new(line).file_name().and_then(|n| n.to_str()) {
            // The kernel keeps 15 characters of a name.
            let name: String = name.chars().take(15).collect();
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A process tree: pid, parent, shell or not, start time.
    fn tree(procs: &[(u32, u32, bool, u64)]) -> (impl Fn(u32) -> Vec<u32>, impl Fn(u32) -> Proc) {
        let kids: HashMap<u32, Vec<u32>> = procs.iter().fold(HashMap::new(), |mut m, &(pid, parent, ..)| {
            m.entry(parent).or_default().push(pid);
            m
        });
        let info: HashMap<u32, Proc> = procs.iter().map(|&(pid, _, shell, start)| (pid, Proc { shell, start })).collect();
        (move |p| kids.get(&p).cloned().unwrap_or_default(), move |p| info[&p])
    }

    #[test]
    fn the_deepest_shell_wins_and_the_newest_among_equals() {
        // kitty (10) with two tabs: fish 11 (older) and fish 12 (newer); in 12, nvim 13 runs a
        // terminal with bash 14 in it.
        let (kids, info) = tree(&[(11, 10, true, 100), (12, 10, true, 200), (13, 12, false, 300), (14, 13, true, 400)]);
        assert_eq!(ranked(10, &kids, &info), vec![14, 12, 11]);
        // Without the nested one, the newer tab comes first.
        let (kids, info) = tree(&[(11, 10, true, 100), (12, 10, true, 200), (13, 12, false, 300)]);
        assert_eq!(ranked(10, &kids, &info)[0], 12);
    }

    #[test]
    fn no_shell_falls_back_to_the_deepest_process_and_nothing_under_the_window_is_no_answer() {
        let (kids, info) = tree(&[(21, 20, false, 100), (22, 21, false, 50), (23, 20, false, 300)]);
        assert_eq!(ranked(20, &kids, &info), vec![22, 23, 21]);
        let (kids, info) = tree(&[]);
        assert!(ranked(30, &kids, &info).is_empty());
    }

    #[test]
    fn a_loop_in_the_tree_does_not_hang() {
        let kids = |p: u32| if p == 1 { vec![2] } else { vec![1] };
        let info = |_| Proc { shell: true, start: 0 };
        assert_eq!(ranked(1, &kids, &info), vec![2]);
    }

    #[test]
    fn this_process_reads_as_itself() {
        let me = std::process::id();
        assert!(start_time(me) > 0);
        assert!(comm(me).is_some());
        assert!(shell_names().contains(&"bash".to_string()));
    }
}
