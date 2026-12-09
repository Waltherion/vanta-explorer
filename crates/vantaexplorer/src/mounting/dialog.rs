//! The two questions mounting can ask: the passphrase for an encrypted drive, and whether to
//! mount read-only an NTFS drive that Windows left in use. Both are modals in the theme's colors,
//! driven from the keyboard like the delete confirmation: Enter does what the marked button says,
//! Escape cancels, and the pane behind gets no keys while one is up.

use super::Volume;
use crate::browser::{self, Theme};

pub enum Dialog {
    /// The passphrase for a locked container. `error` is the last try's ("Wrong passphrase"),
    /// shown under the field, which stays open for another try.
    Unlock { volume: Volume, passphrase: String, error: Option<String> },
    /// Windows was hibernated or shut down with Fast Startup, and left the NTFS drive marked
    /// in use; `read_only`: the keys are on "Mount read-only" (the default) rather than Cancel.
    ReadOnly { volume: Volume, read_only: bool },
}

/// What the person answered.
pub enum Answer {
    /// Nothing yet: the dialog stays.
    Waiting,
    Cancel,
    Unlock(Volume, String),
    MountReadOnly(Volume),
}

impl Dialog {
    pub fn unlock(volume: Volume) -> Self {
        Dialog::Unlock { volume, passphrase: String::new(), error: None }
    }

    pub fn read_only(volume: Volume) -> Self {
        Dialog::ReadOnly { volume, read_only: true }
    }

    /// The object a dialog is about, to tell whether the action running is this dialog's.
    pub fn object(&self) -> &str {
        match self {
            Dialog::Unlock { volume, .. } | Dialog::ReadOnly { volume, .. } => &volume.object,
        }
    }

    /// The unlock failed: the field is emptied for another try, with why under it.
    pub fn failed(&mut self, why: String) {
        if let Dialog::Unlock { passphrase, error, .. } = self {
            passphrase.clear();
            *error = Some(why);
        }
    }

    /// Draws it. `working`: the unlock this dialog started is still running.
    pub fn show(&mut self, ctx: &egui::Context, theme: &Theme, working: bool) -> Answer {
        match self {
            Dialog::Unlock { volume, passphrase, error } => unlock(ctx, theme, volume, passphrase, error.as_deref(), working),
            Dialog::ReadOnly { volume, read_only } => ask_read_only(ctx, theme, volume, read_only),
        }
    }
}

fn hint(ui: &mut egui::Ui, theme: &Theme, text: &str) {
    ui.label(egui::RichText::new(text).small().color(theme.text.gamma_multiply(0.5)));
}

fn unlock(ctx: &egui::Context, theme: &Theme, volume: &Volume, passphrase: &mut String, error: Option<&str>, working: bool) -> Answer {
    let mut answer = Answer::Waiting;
    // While it runs, the keys do nothing: a second Enter must not send the passphrase again.
    let escape = !working && ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Modal::new(egui::Id::new("unlock-drive")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.heading(format!("Unlock {}", volume.name));
        ui.add_space(4.0);
        ui.label("This drive is encrypted. Type its passphrase to open it.");
        ui.add_space(8.0);
        let field = ui.add_enabled(
            !working,
            egui::TextEdit::singleline(passphrase).password(true).hint_text("Passphrase").desired_width(f32::INFINITY),
        );
        if !working {
            field.request_focus();
        }
        let enter = !working && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if let Some(e) = error {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(e).color(theme.error));
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let ready = !working && !passphrase.is_empty();
            let mut glider = browser::Glider::begin(ui);
            let go = browser::choice_button(ui, &mut glider, theme, egui::RichText::new("Unlock"), true);
            let cancel = browser::choice_button(ui, &mut glider, theme, egui::RichText::new("Cancel"), false);
            browser::choice_marking(ui, glider, "unlock", theme, browser::animations(ui.ctx()));
            if working {
                ui.add_space(8.0);
                ui.add(egui::Spinner::new().size(14.0).color(theme.accent));
                ui.label(egui::RichText::new("Unlocking...").color(theme.text.gamma_multiply(0.7)));
            }
            if ready && (go.clicked() || enter) {
                answer = Answer::Unlock(volume.clone(), std::mem::take(passphrase));
            } else if !working && cancel.clicked() {
                answer = Answer::Cancel;
            }
        });
        hint(ui, theme, "Enter unlock · Esc cancel");
    });
    if escape {
        answer = Answer::Cancel;
    }
    answer
}

fn ask_read_only(ctx: &egui::Context, theme: &Theme, volume: &Volume, read_only: &mut bool) -> Answer {
    // Read the keys before drawing, so a button cannot also take them.
    browser::dialog_owns_keys(ctx);
    let tab = browser::dialog_tab(ctx).is_some();
    let (switch, activate, escape) = ctx.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowRight) || tab,
            i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space),
            i.key_pressed(egui::Key::Escape),
        )
    });
    if switch {
        *read_only = !*read_only;
    }
    let mut decision: Option<bool> = if escape {
        Some(false)
    } else if activate {
        Some(*read_only)
    } else {
        None
    };
    egui::Modal::new(egui::Id::new("mount-read-only")).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.heading("Windows is still using this drive");
        ui.add_space(4.0);
        ui.label(format!(
            "Windows was hibernated, or shut down with Fast Startup on, and left \"{}\" marked as in use. \
             Writing to it now could damage what Windows expects to find on it when it starts again.",
            volume.name
        ));
        ui.add_space(4.0);
        ui.label(
            "It can be opened read-only. To use it fully, start Windows and shut it down completely \
             (hold Shift while choosing Shut down, or turn Fast Startup off).",
        );
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let mut glider = browser::Glider::begin(ui);
            if browser::choice_button(ui, &mut glider, theme, egui::RichText::new("Mount read-only"), *read_only).clicked() {
                decision = Some(true);
            }
            if browser::choice_button(ui, &mut glider, theme, egui::RichText::new("Cancel"), !*read_only).clicked() {
                decision = Some(false);
            }
            browser::choice_marking(ui, glider, "read-only", theme, browser::animations(ui.ctx()));
            ui.add_space(8.0);
            hint(ui, theme, "Left, Right choose · Enter confirm · Esc cancel");
        });
    });
    match decision {
        Some(true) => Answer::MountReadOnly(volume.clone()),
        Some(false) => Answer::Cancel,
        None => Answer::Waiting,
    }
}
