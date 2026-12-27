//! Actions of one's own in the right-click menu (`"actions"` in explorer.local.jsonc), as
//! Dolphin's service menus and Thunar's custom actions: a name, a command with the marked files
//! put into it, and what it is offered on.
//!
//! The command is a list, the program and its arguments, each argument with placeholders
//! replaced: `{file}` (the item's path), `{name}`, `{stem}` (the name without its extension),
//! `{ext}`, `{dir}` (the folder it is in) and `{files}`. A command naming `{files}` runs once
//! with every marked item, an argument that is `{files}` alone becoming one argument each; one
//! naming none of it runs once per item. Written as a single string, it is run by `sh -c`, the
//! placeholders quoted for the shell, so pipes and `&&` work.
//!
//! It runs in the background in the folder, without a terminal. When it is done, a line says
//! so; when it fails, the line is its last words on stderr.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct CustomAction {
    pub name: String,
    pub command: Command,
    /// What it is offered on: extensions ("jpg"), "file", "folder", and "here" for the folder's
    /// own menu (right-click its background). Empty: any marked files or folders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Command {
    Argv(Vec<String>),
    Shell(String),
}

/// Whether `action` is offered on the marked items, each with whether it is a folder.
pub fn applies(action: &CustomAction, items: &[(PathBuf, bool)]) -> bool {
    if items.is_empty() || action.on.iter().any(|o| o == "here") && action.on.len() == 1 {
        return false;
    }
    if action.on.is_empty() {
        return true;
    }
    items.iter().all(|(path, is_dir)| {
        action.on.iter().any(|o| match o.as_str() {
            "folder" => *is_dir,
            "file" => !*is_dir,
            "here" => false,
            ext => !*is_dir && path.extension().is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(ext.trim_start_matches('.'))),
        })
    })
}

/// Whether `action` is offered in a folder's own menu.
pub fn applies_here(action: &CustomAction) -> bool {
    action.on.iter().any(|o| o == "here")
}

/// The commands to run, each as program and arguments, and the folder to run it in.
pub fn commands(action: &CustomAction, items: &[PathBuf]) -> Vec<(Vec<String>, PathBuf)> {
    build(action, items, None)
}

/// The command for a folder's own menu: `{dir}` and `{file}` are both the folder.
pub fn commands_here(action: &CustomAction, folder: &Path) -> Vec<(Vec<String>, PathBuf)> {
    build(action, &[folder.to_path_buf()], Some(folder))
}

fn build(action: &CustomAction, items: &[PathBuf], here: Option<&Path>) -> Vec<(Vec<String>, PathBuf)> {
    let together = match &action.command {
        Command::Argv(argv) => argv.iter().any(|a| a.contains("{files}")),
        Command::Shell(s) => s.contains("{files}"),
    };
    let dir_of = |p: &Path| here.map(Path::to_path_buf).or_else(|| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("/"));
    let groups: Vec<&[PathBuf]> = if together { vec![items] } else { items.chunks(1).collect() };
    groups
        .into_iter()
        .filter(|g| !g.is_empty())
        .map(|group| {
            let first = &group[0];
            let dir = dir_of(first);
            let argv = match &action.command {
                Command::Argv(argv) => {
                    let mut out = Vec::new();
                    for a in argv {
                        if a == "{files}" {
                            out.extend(group.iter().map(|p| p.to_string_lossy().into_owned()));
                        } else {
                            let all = group.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ");
                            out.push(fill(a, first, &dir, |s| s.to_string()).replace("{files}", &all));
                        }
                    }
                    out
                }
                Command::Shell(s) => {
                    let all = group.iter().map(|p| quote(&p.to_string_lossy())).collect::<Vec<_>>().join(" ");
                    let script = fill(s, first, &dir, quote).replace("{files}", &all);
                    vec!["sh".into(), "-c".into(), script]
                }
            };
            (argv, dir)
        })
        .collect()
}

fn fill(template: &str, path: &Path, dir: &Path, wrap: impl Fn(&str) -> String) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // One pass, so a file whose name holds "{dir}" is not filled in again.
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let found = [("{file}", wrap(&path.to_string_lossy())), ("{name}", wrap(&name)), ("{stem}", wrap(&stem)), ("{ext}", wrap(&ext)), ("{dir}", wrap(&dir.to_string_lossy()))]
            .into_iter()
            .find(|(k, _)| tail.starts_with(k));
        match found {
            Some((k, v)) => {
                out.push_str(&v);
                rest = &tail[k.len()..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `s` as one word for sh.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// What finished since last asked, as the line to show.
static DONE: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn take_done() -> Vec<String> {
    std::mem::take(&mut *DONE.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Runs the commands one after the other on a thread; `wake` asks for a frame when done.
/// Has the status bar say `line`, from any thread.
pub fn say(line: String) {
    log::info!("{line}");
    DONE.lock().unwrap_or_else(|e| e.into_inner()).push(line);
}

pub fn run(name: String, commands: Vec<(Vec<String>, PathBuf)>, wake: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut failure = None;
        for (argv, dir) in &commands {
            let Some((program, args)) = argv.split_first() else { continue };
            let out = std::process::Command::new(program).args(args).current_dir(dir).stdin(std::process::Stdio::null()).output();
            match out {
                Ok(o) if o.status.success() => {}
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr);
                    let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
                    failure = Some(if last.is_empty() { format!("{name} failed ({})", o.status) } else { format!("{name} failed: {last}") });
                    break;
                }
                Err(e) => {
                    failure = Some(format!("{name}: could not start {program}: {e}"));
                    break;
                }
            }
        }
        let line = failure.unwrap_or_else(|| format!("{name}: done"));
        say(line);
        wake();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(command: Command, on: &[&str]) -> CustomAction {
        CustomAction { name: "t".into(), command, on: on.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn it_is_offered_on_what_it_names() {
        let jpg = (PathBuf::from("/a/b.JPG"), false);
        let txt = (PathBuf::from("/a/c.txt"), false);
        let dir = (PathBuf::from("/a/d"), true);
        let images = act(Command::Shell(String::new()), &["jpg", "png"]);
        assert!(applies(&images, std::slice::from_ref(&jpg)));
        assert!(!applies(&images, &[jpg.clone(), txt.clone()]), "only when every marked item is one");
        assert!(!applies(&images, std::slice::from_ref(&dir)));
        let any = act(Command::Shell(String::new()), &[]);
        assert!(applies(&any, &[dir.clone(), txt]));
        let here = act(Command::Shell(String::new()), &["here"]);
        assert!(!applies(&here, &[dir]) && applies_here(&here));
    }

    #[test]
    fn placeholders_are_filled_in() {
        let a = act(Command::Argv(vec!["magick".into(), "{file}".into(), "{dir}/{stem}-small.{ext}".into()]), &[]);
        let c = commands(&a, &[PathBuf::from("/p/x.jpg"), PathBuf::from("/p/y {dir}.png")]);
        assert_eq!(c.len(), 2, "once per file");
        assert_eq!(c[0].0, ["magick", "/p/x.jpg", "/p/x-small.jpg"]);
        assert_eq!(c[1].0, ["magick", "/p/y {dir}.png", "/p/y {dir}-small.png"]);
        assert_eq!(c[1].1, PathBuf::from("/p"));

        let all = act(Command::Argv(vec!["meld".into(), "{files}".into()]), &[]);
        assert_eq!(commands(&all, &[PathBuf::from("/a"), PathBuf::from("/b")]), [(vec!["meld".to_string(), "/a".into(), "/b".into()], PathBuf::from("/"))]);

        let sh = act(Command::Shell("sha256sum {files} > sums.txt".into()), &[]);
        assert_eq!(commands(&sh, &[PathBuf::from("/q/it's")])[0].0[2], r"sha256sum '/q/it'\''s' > sums.txt");
    }

    #[test]
    fn here_is_the_folder_itself() {
        let a = act(Command::Argv(vec!["nvim".into(), "{dir}".into()]), &["here"]);
        assert_eq!(commands_here(&a, Path::new("/p/q")), [(vec!["nvim".to_string(), "/p/q".into()], PathBuf::from("/p/q"))]);
    }

    #[test]
    fn a_failure_says_why() {
        let a = act(Command::Shell("echo working; echo 'no such size' >&2; exit 3".into()), &[]);
        let (tx, rx) = std::sync::mpsc::channel();
        run("Shrink".into(), commands(&a, &[std::env::temp_dir().join("x")]), move || tx.send(()).unwrap());
        rx.recv().unwrap();
        assert!(take_done().contains(&"Shrink failed: no such size".to_string()));
    }
}
