//! Keys of one's own (`"keys"` in explorer.local.jsonc): a palette command, or an action of
//! one's own, on a key combination, by its name in the palette.
//!
//! ```jsonc
//! "keys": {
//!   "Terminal in this folder": "Ctrl+Alt+Enter",
//!   "Close tab": ["Ctrl+W", "Ctrl+F4"],
//!   "Split side by side": "",
//! }
//! ```
//!
//! Nothing in Explorer's key handling changes for it. At the top of each frame, before egui sees
//! the keys (`translate`), a key set here is taken out and its command picked as the palette
//! picks it; a command's own key that is no longer among its keys is taken out too. Taken out in
//! one pass, so two commands can swap keys. Ctrl with C, X or V never reaches egui as a key
//! (egui-winit makes it Copy, Cut or Paste), so main.rs asks `clipboard_key` for those as the
//! keystroke comes in.
//!
//! Only combinations: a key with Ctrl or Alt, or one that types nothing (F1 to F12, Delete,
//! Insert). A letter alone is typing, which filters the list.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use egui::{Key, Modifiers};

/// A key and the modifiers held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Chord {
    pub fn new(key: Key, m: Modifiers) -> Self {
        Chord { key, ctrl: m.ctrl || m.command, alt: m.alt, shift: m.shift }
    }

    /// `Ctrl+Shift+Page Down`, `F4`, `Ctrl+,`: as the palette and F1 write keys.
    pub fn parse(text: &str) -> Option<Chord> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        // "Ctrl++" is Ctrl and the plus key.
        let (mods, key) = match text.strip_suffix("++") {
            Some(m) => (m, "+"),
            None => match text.rsplit_once('+') {
                Some((m, k)) if !k.is_empty() => (m, k),
                _ => ("", text),
            },
        };
        let mut c = Chord { key: Key::A, ctrl: false, alt: false, shift: false };
        for m in mods.split('+').filter(|m| !m.is_empty()) {
            match m.trim().to_lowercase().as_str() {
                "ctrl" | "control" => c.ctrl = true,
                "alt" => c.alt = true,
                "shift" => c.shift = true,
                _ => return None,
            }
        }
        let key = key.trim();
        let squeezed: String = key.split_whitespace().collect();
        c.key = key_named(&squeezed)?;
        Some(c)
    }

    pub fn text(self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.alt {
            out.push_str("Alt+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        out.push_str(match self.key {
            Key::ArrowLeft => "Left",
            Key::ArrowRight => "Right",
            Key::ArrowUp => "Up",
            Key::ArrowDown => "Down",
            Key::PageUp => "Page Up",
            Key::PageDown => "Page Down",
            Key::Comma => ",",
            Key::Period => ".",
            Key::Slash => "/",
            Key::Semicolon => ";",
            Key::Backslash => "\\",
            Key::Quote => "'",
            Key::OpenBracket => "[",
            Key::CloseBracket => "]",
            Key::Backtick => "`",
            Key::Equals => "=",
            k => k.name(),
        });
        out
    }

    /// Whether it can be a key of one's own: with Ctrl or Alt, or a key that types nothing.
    pub fn allowed(self) -> bool {
        let quiet = matches!(
            self.key,
            Key::F1 | Key::F2 | Key::F3 | Key::F4 | Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 | Key::F11 | Key::F12 | Key::Delete | Key::Insert
        );
        let basic = matches!(self.key, Key::Escape | Key::Tab | Key::Enter) && !self.ctrl && !self.alt;
        (self.ctrl || self.alt || quiet) && !basic
    }

}

/// A key by its name, upper or lower case: egui's names, and what keys are called besides.
fn key_named(name: &str) -> Option<Key> {
    Key::from_name(name).or_else(|| {
        let lower = name.to_lowercase();
        match lower.as_str() {
            "return" => Some(Key::Enter),
            "esc" => Some(Key::Escape),
            "del" => Some(Key::Delete),
            "ins" => Some(Key::Insert),
            "pgup" => Some(Key::PageUp),
            "pgdn" | "pgdown" => Some(Key::PageDown),
            _ => Key::ALL.iter().copied().find(|k| k.name().to_lowercase() == lower),
        }
    })
}

/// The keys a command has: its own unless set (`keys`), none when set to nothing.
pub fn keys_of(label: &str, default: &str, set: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    match set.get(label) {
        Some(own) => own.iter().filter_map(|k| Chord::parse(k)).map(Chord::text).collect(),
        None => default.split(", ").filter(|k| !k.is_empty()).map(String::from).collect(),
    }
}

/// The commands that cannot have a key of their own: the list's own motion.
pub fn fixed(label: &str) -> bool {
    label == "Open"
}

/// What a frame's keys do with keys of one's own.
pub struct Bindings {
    /// A key set, and the command or action it picks.
    own: Vec<(Chord, String)>,
    /// A command's own key, no longer among its keys.
    gone: Vec<Chord>,
}

impl Bindings {
    pub fn new(set: &BTreeMap<String, Vec<String>>) -> Bindings {
        let mut own = Vec::new();
        let mut gone = Vec::new();
        for (label, keys) in set {
            if fixed(label) {
                continue;
            }
            let defaults: Vec<Chord> = crate::palette::COMMANDS
                .iter()
                .find(|c| c.label == label)
                .map(|c| c.keys.split(", ").filter_map(Chord::parse).collect())
                .unwrap_or_default();
            for k in keys {
                match Chord::parse(k) {
                    // A command's own key may stay among its keys, whatever it is (Space).
                    Some(c) if c.allowed() || defaults.contains(&c) => own.push((c, label.clone())),
                    _ => log::warn!("keys: \"{k}\" for {label} is not a key combination with Ctrl or Alt, or F1 to F12, Delete or Insert; left out"),
                }
            }
            for d in defaults {
                if !own.iter().any(|(c, l)| *c == d && l == label) {
                    gone.push(d);
                }
            }
        }
        Bindings { own, gone }
    }

    pub fn is_empty(&self) -> bool {
        self.own.is_empty() && self.gone.is_empty()
    }

    /// Takes the keys of one's own out of `events`, and the commands' own keys that are gone;
    /// returns the command or action picked first. Both pressing and letting go are taken, so
    /// egui never holds a key it was not told of.
    pub fn translate(&self, events: &mut Vec<egui::Event>) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut picked = None;
        events.retain(|e| {
            let egui::Event::Key { key, modifiers, pressed, .. } = e else { return true };
            let chord = Chord::new(*key, *modifiers);
            match self.decide(chord) {
                Decision::Own(label) => {
                    if *pressed && picked.is_none() {
                        picked = Some(label.to_string());
                    }
                    false
                }
                Decision::Gone => false,
                Decision::Default => true,
            }
        });
        picked
    }

    fn decide(&self, chord: Chord) -> Decision<'_> {
        if let Some((_, label)) = self.own.iter().find(|(c, _)| *c == chord) {
            Decision::Own(label)
        } else if self.gone.contains(&chord) {
            Decision::Gone
        } else {
            Decision::Default
        }
    }
}

enum Decision<'a> {
    Own(&'a str),
    Gone,
    Default,
}

/// What a keystroke does with keys of one's own.
pub enum Clip {
    /// Picks a command or action (`translate` gives it in the next frame), or is the key
    /// Settings waits for.
    Own,
    /// Is a command's own key no longer among its keys: does nothing.
    Gone,
    /// Does what it always did.
    Default,
}

/// Keys of one's own, as `Settings::keys` has them.
type Set = BTreeMap<String, Vec<String>>;

thread_local! {
    /// What is set now, and what it does.
    static BOUND: RefCell<(Set, Option<Bindings>)> = const { RefCell::new((BTreeMap::new(), None)) };
    /// Whether keys are the window's now: no dialog, palette or text field has them.
    static LIVE: Cell<bool> = const { Cell::new(false) };
    /// A command picked by a keystroke main.rs saw before egui did.
    static PICKED: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Settings is waiting for a key to set.
    static RECORDING: Cell<bool> = const { Cell::new(false) };
    /// The key Settings waited for.
    static RECORDED: Cell<Option<Chord>> = const { Cell::new(None) };
}

/// The keys set now; made again when they changed.
pub fn update(set: &BTreeMap<String, Vec<String>>) {
    BOUND.with(|b| {
        let mut b = b.borrow_mut();
        if b.1.is_none() || b.0 != *set {
            *b = (set.clone(), Some(Bindings::new(set)));
        }
    });
}

pub fn set_live(live: bool) {
    LIVE.with(|l| l.set(live));
}

pub fn set_recording(on: bool) {
    RECORDING.with(|r| r.set(on));
}

pub fn recording() -> bool {
    RECORDING.with(Cell::get)
}

/// The key pressed while Settings waited for one.
pub fn take_recorded() -> Option<Chord> {
    RECORDED.with(Cell::take)
}

/// This frame's keys, as `Bindings::translate`, when they are the window's.
/// While Settings waits for a key, the keys are taken here for it, so nothing else acts on them.
pub fn translate(events: &mut Vec<egui::Event>) -> Option<String> {
    if recording() {
        events.retain(|e| {
            let egui::Event::Key { key, modifiers, pressed, .. } = e else { return true };
            if *pressed && RECORDED.with(|r| r.get().is_none()) {
                RECORDED.with(|r| r.set(Some(Chord::new(*key, *modifiers))));
            }
            false
        });
        return None;
    }
    if !LIVE.with(Cell::get) {
        return None;
    }
    let from_events = BOUND.with(|b| b.borrow().1.as_ref().and_then(|b| b.translate(events)));
    PICKED.with(|p| p.borrow_mut().take()).or(from_events)
}

/// Ctrl with C, X or V as it comes in, before egui-winit makes it Copy, Cut or Paste.
pub fn clipboard_key(chord: Chord) -> Clip {
    if recording() {
        RECORDED.with(|r| r.set(Some(chord)));
        return Clip::Own;
    }
    if !LIVE.with(Cell::get) {
        return Clip::Default;
    }
    BOUND.with(|b| match b.borrow().1.as_ref().map(|b| b.decide(chord)) {
        Some(Decision::Own(label)) => {
            PICKED.with(|p| *p.borrow_mut() = Some(label.to_string()));
            Clip::Own
        }
        Some(Decision::Gone) => Clip::Gone,
        _ => Clip::Default,
    })
}

/// Which command has `chord` now, of its own or set: for a key about to be set, what else
/// would lose it. `set` is what is set now; `actions` the actions of one's own.
pub fn taken_by(chord: Chord, set: &BTreeMap<String, Vec<String>>, except: &str) -> Option<String> {
    for (label, keys) in set {
        if label != except && keys.iter().filter_map(|k| Chord::parse(k)).any(|c| c == chord) {
            return Some(label.clone());
        }
    }
    crate::palette::COMMANDS
        .iter()
        .filter(|c| c.label != except && !set.contains_key(c.label))
        .find(|c| c.keys.split(", ").filter_map(Chord::parse).any(|d| d == chord))
        .map(|c| c.label.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(pairs: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        pairs.iter().map(|(l, k)| (l.to_string(), k.iter().map(|s| s.to_string()).collect())).collect()
    }

    fn press(key: Key, m: Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: m }
    }

    #[test]
    fn every_key_the_palette_shows_reads_and_is_written_back_the_same() {
        for c in crate::palette::COMMANDS {
            for k in c.keys.split(", ").filter(|k| !k.is_empty()) {
                let chord = Chord::parse(k).unwrap_or_else(|| panic!("{}: {k}", c.label));
                assert_eq!(chord.text(), k, "{}", c.label);
            }
        }
        assert_eq!(Chord::parse("ctrl+alt+return").unwrap().text(), "Ctrl+Alt+Enter");
        assert_eq!(Chord::parse("Ctrl++").unwrap().text(), "Ctrl+Plus");
        assert_eq!(Chord::parse("Ctrl+pagedown").unwrap().text(), "Ctrl+Page Down");
        assert_eq!(Chord::parse("Super+T"), None);
    }

    #[test]
    fn a_letter_alone_is_typing() {
        assert!(!Chord::parse("T").unwrap().allowed());
        assert!(!Chord::parse("Shift+T").unwrap().allowed());
        assert!(Chord::parse("Alt+T").unwrap().allowed());
        assert!(Chord::parse("F7").unwrap().allowed());
        assert!(!Chord::parse("Escape").unwrap().allowed());
    }

    #[test]
    fn a_key_set_picks_its_command_and_the_old_one_is_gone() {
        let b = Bindings::new(&set(&[("Close tab", &["Ctrl+F4"]), ("Terminal in this folder", &[])]));
        let mut ev = vec![press(Key::F4, Modifiers::CTRL), press(Key::W, Modifiers::CTRL), press(Key::F4, Modifiers::NONE), press(Key::A, Modifiers::CTRL)];
        assert_eq!(b.translate(&mut ev).as_deref(), Some("Close tab"));
        // Ctrl+W, Close tab's own, and F4, the terminal's, are gone; Ctrl+A stays.
        assert_eq!(ev, vec![press(Key::A, Modifiers::CTRL)]);
    }

    #[test]
    fn two_commands_can_swap_keys() {
        let b = Bindings::new(&set(&[("New tab", &["Ctrl+W"]), ("Close tab", &["Ctrl+T"])]));
        let mut ev = vec![press(Key::T, Modifiers::CTRL)];
        assert_eq!(b.translate(&mut ev).as_deref(), Some("Close tab"));
        let mut ev = vec![press(Key::W, Modifiers::CTRL)];
        assert_eq!(b.translate(&mut ev).as_deref(), Some("New tab"));
    }

    #[test]
    fn a_command_keeps_its_own_key_whatever_it_is() {
        let b = Bindings::new(&set(&[("Show or hide the preview", &["Space", "Alt+P"]), ("Reload", &["R"])]));
        let mut ev = vec![press(Key::Space, Modifiers::NONE), press(Key::R, Modifiers::NONE)];
        assert_eq!(b.translate(&mut ev).as_deref(), Some("Show or hide the preview"));
        // R alone is typing: left out, and Reload's F5 is gone.
        assert_eq!(ev, vec![press(Key::R, Modifiers::NONE)]);
        let mut ev = vec![press(Key::F5, Modifiers::NONE)];
        assert_eq!(b.translate(&mut ev), None);
        assert!(ev.is_empty());
    }

    #[test]
    fn ctrl_c_is_decided_as_it_comes_in() {
        update(&set(&[("Copy", &["Ctrl+Insert"]), ("Copy the path as text", &["Ctrl+Shift+C"])]));
        set_live(true);
        let c = |shift, alt| Chord { key: Key::C, ctrl: true, alt, shift };
        assert!(matches!(clipboard_key(c(false, false)), Clip::Gone));
        assert!(matches!(clipboard_key(c(true, false)), Clip::Own));
        assert_eq!(translate(&mut Vec::new()).as_deref(), Some("Copy the path as text"), "picked in the next frame");
        assert!(matches!(clipboard_key(c(false, true)), Clip::Gone), "Ctrl+Alt+C is gone with it");
        set_live(false);
        assert!(matches!(clipboard_key(c(false, false)), Clip::Default), "a text field has the keys");
        set_recording(true);
        assert!(matches!(clipboard_key(c(false, false)), Clip::Own));
        assert_eq!(take_recorded(), Some(c(false, false)), "the key Settings waits for");
        set_recording(false);
    }

    #[test]
    fn what_has_a_key_now_is_found() {
        let s = set(&[("Close tab", &["Ctrl+F4"])]);
        assert_eq!(taken_by(Chord::parse("Ctrl+F4").unwrap(), &s, "New tab").as_deref(), Some("Close tab"));
        assert_eq!(taken_by(Chord::parse("Ctrl+T").unwrap(), &s, "Close tab").as_deref(), Some("New tab"));
        assert_eq!(taken_by(Chord::parse("Ctrl+W").unwrap(), &s, "x"), None, "Close tab's own is gone");
    }
}
