//! Mounting drives that are not mounted, and unmounting the ones that are, the way Dolphin,
//! Nautilus and Thunar do it: through udisks2, which lets the user mount a USB stick without a
//! password and asks polkit (and through it the desktop's agent, which asks the user) for an
//! internal drive. Nothing is mounted unless a person clicks it: there is no automounting.
//!
//! The parts: `volumes` decides which unmounted drives are offered and what they are called,
//! `udisks` reads and watches udisks and runs its actions, `holders` finds who keeps a drive busy,
//! `hidden` remembers the drives taken out of the sidebar, and `dialog` asks for a passphrase or
//! whether to mount read-only, and `images` mounts disk images as drives. This file runs the actions off the UI thread, one at a time, and
//! lets go of what Explorer itself holds on a drive before unmounting it.

pub mod dialog;
pub mod hidden;
pub mod holders;
pub mod images;
pub mod udisks;
pub mod volumes;

pub use volumes::Volume;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;
use udisks::{Failure, Kind, Known};

/// A busy unmount is tried once more after this, since what Explorer let go of (a folder
/// watch, a thumbnail being read) may take a moment to be gone.
const BUSY_RETRY: Duration = Duration::from_millis(700);

/// What the sidebar (or the palette) asks for.
#[derive(Clone, Debug)]
pub enum Request {
    /// Mount an unmounted drive and open it; a locked one asks for its passphrase first.
    Mount(Volume),
    /// Unmount a mounted drive, and with `eject`, lock its container and power its drive off so
    /// it can be pulled out.
    Unmount { device: String, mountpoint: PathBuf, name: String, eject: bool },
}

/// An action to run.
pub enum Job {
    Mount { volume: Volume, read_only: bool },
    /// Unlock with the passphrase, then mount what the container holds.
    Unlock { volume: Volume, passphrase: String },
    Unmount { device: String, mountpoint: PathBuf, name: String, eject: bool, known: Option<Known> },
    /// Mount what this disk image holds, read-only.
    Image(PathBuf),
}

/// How an action ended.
#[derive(Debug)]
pub enum Done {
    Mounted { name: String, at: PathBuf, read_only: bool },
    /// The mount failed. `windows`: an NTFS volume Windows left in use (hibernated, or shut down
    /// with Fast Startup), which can still be mounted read-only.
    MountFailed { volume: Volume, failure: Failure, windows: bool },
    /// The passphrase did not open it, or the unlock failed some other way.
    UnlockFailed { failure: Failure },
    /// `note`: it is unmounted, but locking it or powering it off went wrong.
    Unmounted { name: String, ejected: bool, note: Option<String> },
    UnmountFailed { name: String, message: String },
    ImageFailed { image: PathBuf, failure: Failure },
}

/// One action at a time, on a thread of its own: a mount may wait minutes for a password.
#[derive(Default)]
pub struct Jobs {
    running: Option<(String, Receiver<Done>)>,
}

impl Jobs {
    /// Starts `job`, unless another is running. Returns whether it started.
    pub fn start(&mut self, job: Job) -> bool {
        if self.running.is_some() {
            return false;
        }
        let id = match &job {
            Job::Mount { volume, .. } | Job::Unlock { volume, .. } => volume.object.clone(),
            Job::Unmount { device, .. } => device.clone(),
            Job::Image(path) => path.to_string_lossy().into_owned(),
        };
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new().name("vx-mount".into()).spawn(move || {
            let _ = tx.send(run(job));
        });
        if spawned.is_ok() {
            self.running = Some((id, rx));
        }
        spawned.is_ok()
    }

    /// What the running action is on: a volume's udisks object, or a mounted device.
    pub fn busy(&self) -> Option<&str> {
        self.running.as_ref().map(|(id, _)| id.as_str())
    }

    /// The action that just ended, if one did.
    pub fn poll(&mut self) -> Option<Done> {
        let done = match self.running.as_ref()?.1.try_recv() {
            Ok(d) => d,
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            // The thread died without answering; say so rather than stay busy forever.
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Done::UnmountFailed { name: "The drive".into(), message: "the action stopped without an answer".into() }
            }
        };
        self.running = None;
        Some(done)
    }
}

fn run(job: Job) -> Done {
    match job {
        Job::Mount { volume, read_only } => match udisks::mount(&volume.object, read_only) {
            Ok(at) => Done::Mounted { name: volume.name, at, read_only },
            Err(failure) => {
                let windows = !read_only && udisks::windows_left_it_in_use(&volume.fstype, &failure.message);
                Done::MountFailed { volume, failure, windows }
            }
        },
        Job::Image(image) => match images::mount(&image) {
            Ok(at) => Done::Mounted { name: image.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()), at, read_only: true },
            Err(failure) => Done::ImageFailed { image, failure },
        },
        Job::Unlock { volume, passphrase } => {
            let clear = match udisks::unlock(&volume.object, &passphrase) {
                Ok(c) => c,
                Err(failure) => return Done::UnlockFailed { failure },
            };
            drop(passphrase);
            match udisks::mount_unlocked(&clear) {
                Ok(at) => Done::Mounted { name: volume.name, at, read_only: false },
                // What it holds, as a drive of its own: it shows in the sidebar unlocked now.
                Err(failure) => Done::MountFailed { volume: Volume { object: clear, locked: false, fstype: String::new(), ..volume }, failure, windows: false },
            }
        }
        Job::Unmount { device, mountpoint, name, eject, known } => {
            let Some(known) = known else {
                return Done::UnmountFailed { name, message: format!("udisks does not know {device}") };
            };
            let mut result = udisks::unmount(&known.object);
            if result.as_ref().is_err_and(|f| f.kind == Kind::Busy) {
                std::thread::sleep(BUSY_RETRY);
                result = udisks::unmount(&known.object);
            }
            if let Err(f) = result {
                let message = if f.kind == Kind::Busy {
                    holders::describe(&holders::scan(Path::new("/proc"), &mountpoint)).unwrap_or(f.message)
                } else {
                    f.message
                };
                return Done::UnmountFailed { name, message };
            }
            // An unlocked container is locked again once its contents are unmounted, as the
            // other file managers do: it shows as locked, and a pulled stick leaves nothing open.
            let mut note = None;
            if known.backing != "/" {
                if let Err(f) = udisks::lock(&known.backing) {
                    note = Some(format!("could not lock it again: {}", f.message));
                }
            }
            images::let_go(&known.object);
            if eject && note.is_none() {
                if let Err(f) = udisks::power_off(&known) {
                    note = Some(format!("could not power it off: {}", f.message));
                }
            }
            Done::Unmounted { name, ejected: eject, note }
        }
    }
}

/// Every tab inside `mountpoint` goes to the home folder, in every pane, so Explorer itself is
/// not what keeps the drive busy. Returns how many moved.
pub fn leave(ws: &mut crate::panes::Workspace, mountpoint: &Path) -> usize {
    let home = crate::panes::home_dir();
    let mut moved = 0;
    for pane in &mut ws.panes {
        let mut any = false;
        for tab in &mut pane.tabs {
            if tab.path().starts_with(mountpoint) {
                tab.navigate(home.clone());
                any = true;
                moved += 1;
            }
        }
        if any {
            if let Some(map) = &mut pane.map {
                map.forget_under(mountpoint);
            }
        }
    }
    crate::diskmap::forget_kept(mountpoint);
    moved
}

/// Lets go of the rest of what Explorer may hold under `mountpoint`: the preview of a file on
/// it, a folder size being counted there, and its own working folder when it was started from
/// one. The folder watches follow the tabs (`watch.sync`, which the caller runs).
pub fn release(mountpoint: &Path, preview: &mut crate::preview::Preview, dir_size: &mut crate::dir_size::DirSize) {
    if preview.current_path().is_some_and(|p| p.starts_with(mountpoint)) {
        preview.clear();
    }
    dir_size.stop_under(mountpoint);
    if std::env::current_dir().is_ok_and(|d| d.starts_with(mountpoint)) {
        let _ = std::env::set_current_dir(crate::panes::home_dir());
    }
}
