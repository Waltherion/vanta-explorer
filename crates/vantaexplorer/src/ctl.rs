//! `vantaexplorer ctl`: other programs, keys and scripts telling an open window what to show.
//!
//! The order goes to the window used last (`windows::by_use`) over the socket the windows find
//! each other by. `reveal` and `open` start a window when there is none.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::windows::{self, Order};

pub const USAGE: &str = "usage: vantaexplorer ctl reveal <path>          show a file or folder in its own folder, marked
       vantaexplorer ctl open [--tab] <folder>  go to a folder, with --tab in a new tab
       vantaexplorer ctl select <path>...       mark these in the folder shown";

/// How long a window just started gets to answer.
const START_LIMIT: Duration = Duration::from_secs(10);

/// Carries the arguments after `ctl` out; what the process exits with.
pub fn run(args: &[String]) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_else(|_| crate::panes::home_dir());
    let order = match parse(args, &cwd) {
        Ok(o) => o,
        Err(why) => {
            eprintln!("vantaexplorer ctl: {why}\n\n{USAGE}");
            return 2;
        }
    };
    match check(&order).and_then(|()| send(&order)) {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("vantaexplorer ctl: {why}");
            1
        }
    }
}

fn parse(args: &[String], cwd: &Path) -> Result<Order, String> {
    let (verb, rest) = args.split_first().ok_or("what to do is missing")?;
    let mut tab = false;
    let mut names = Vec::new();
    let mut only_names = false;
    for a in rest {
        match a.as_str() {
            "--" if !only_names => only_names = true,
            "--tab" if !only_names && verb == "open" => tab = true,
            _ if !only_names && a.starts_with("--") => return Err(format!("unknown option {a}")),
            _ => names.push(whole(a, cwd)),
        }
    }
    let one = |names: Vec<PathBuf>| match <[PathBuf; 1]>::try_from(names) {
        Ok([p]) => Ok(p),
        Err(n) if n.is_empty() => Err(format!("{verb} takes a path")),
        Err(_) => Err(format!("{verb} takes one path")),
    };
    match verb.as_str() {
        "reveal" => Ok(Order::Reveal(one(names)?)),
        "open" => Ok(Order::Open { path: one(names)?, tab }),
        "select" if names.is_empty() => Err("select takes a path or more".into()),
        "select" => Ok(Order::Select(names)),
        _ => Err(format!("unknown command {verb}")),
    }
}

/// `arg` as a whole path: a `file://` address and a tag's place are taken too. Links stay as
/// they were typed; only `.` and `..` go.
fn whole(arg: &str, cwd: &Path) -> PathBuf {
    if let Some(p) = crate::recent::uri_to_path(arg) {
        return p;
    }
    if crate::tags::is_gathered(Path::new(arg)) {
        return arg.into();
    }
    let mut out = PathBuf::new();
    for c in cwd.join(arg).components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// What can be told before a window is asked.
fn check(order: &Order) -> Result<(), String> {
    let there = |p: &Path| p.symlink_metadata().map(|_| ()).map_err(|e| format!("{}: {}", p.display(), why(&e)));
    match order {
        Order::Reveal(p) if p.parent().is_none() => Err(format!("{} is in no folder; use open", p.display())),
        Order::Reveal(p) => there(p),
        Order::Open { path, .. } if crate::tags::is_gathered(path) || path.is_dir() => Ok(()),
        Order::Open { path, .. } => there(path).and_then(|()| Err(format!("{} is not a folder; use reveal", path.display()))),
        Order::Select(paths) => paths.iter().try_for_each(|p| there(p)),
    }
}

fn why(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "no such file or folder".into(),
        std::io::ErrorKind::PermissionDenied => "permission denied".into(),
        _ => e.to_string(),
    }
}

fn send(order: &Order) -> Result<(), String> {
    for pid in windows::by_use() {
        // One that does not answer is a file chooser, or on its way out: the next one.
        if let Some(answer) = windows::order(pid, order) {
            return answer;
        }
    }
    let folder = match order {
        Order::Open { path, .. } => path,
        Order::Reveal(p) => p.parent().unwrap_or(p),
        Order::Select(_) => return Err("no Vanta Explorer window is open".into()),
    };
    let pid = start(folder).map_err(|e| format!("could not start Vanta Explorer: {e}"))?;
    // The folder is what it opened on; only what to mark there is left to say.
    if matches!(order, Order::Open { .. }) {
        return Ok(());
    }
    let since = Instant::now();
    while since.elapsed() < START_LIMIT {
        std::thread::sleep(Duration::from_millis(50));
        if let Some(answer) = windows::order(pid, order) {
            return answer;
        }
    }
    Err("the window did not answer".into())
}

/// A window of its own on `folder`, in a session of its own: it outlives this command and the
/// terminal it was given in.
fn start(folder: &Path) -> std::io::Result<u32> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg(folder).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    Ok(cmd.spawn()?.id())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &[&str]) -> Result<Order, String> {
        parse(&line.iter().map(|s| s.to_string()).collect::<Vec<_>>(), Path::new("/home/u/dir"))
    }

    #[test]
    fn orders_are_read() {
        assert_eq!(read(&["reveal", "a b.txt"]), Ok(Order::Reveal("/home/u/dir/a b.txt".into())));
        assert_eq!(read(&["reveal", "../x/./y/"]), Ok(Order::Reveal("/home/u/x/y".into())));
        assert_eq!(read(&["reveal", "file:///tmp/%C3%A6%20b"]), Ok(Order::Reveal("/tmp/æ b".into())));
        assert_eq!(read(&["open", "/usr"]), Ok(Order::Open { path: "/usr".into(), tab: false }));
        for line in [["open", "--tab", "/usr"], ["open", "/usr", "--tab"]] {
            assert_eq!(read(&line), Ok(Order::Open { path: "/usr".into(), tab: true }));
        }
        assert_eq!(read(&["open", "."]), Ok(Order::Open { path: "/home/u/dir".into(), tab: false }));
        assert_eq!(read(&["open", "vantaexplorer://recent"]), Ok(Order::Open { path: "vantaexplorer://recent".into(), tab: false }));
        assert_eq!(read(&["select", "a", "/b"]), Ok(Order::Select(vec!["/home/u/dir/a".into(), "/b".into()])));
        assert_eq!(read(&["select", "--", "--tab"]), Ok(Order::Select(vec!["/home/u/dir/--tab".into()])));
    }

    #[test]
    fn what_makes_no_sense_is_refused() {
        for line in [&[][..], &["reveal"], &["reveal", "a", "b"], &["open"], &["open", "--new", "a"], &["reveal", "--tab", "a"], &["select"], &["quit"]] {
            assert!(read(line).is_err(), "{line:?}");
        }
        assert!(check(&Order::Reveal("/".into())).is_err());
        assert!(check(&Order::Reveal("/no/such/thing".into())).is_err());
        assert!(check(&Order::Open { path: "/etc/hostname".into(), tab: false }).is_err());
        assert!(check(&Order::Open { path: "/etc".into(), tab: true }).is_ok());
    }
}
