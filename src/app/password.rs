//! The windows for passwords: one asks for the password of a protected file, the
//! other one saves the open file with a password, or without the one it has.

use super::{App, theme};
use eframe::egui::{self, Align, Key, Layout, Ui, ViewportCommand};
use std::path::{Path, PathBuf};

pub(super) enum PasswordWindow {
    /// A protected file is to be opened.
    Unlock { path: PathBuf, typed: String, is_wrong: bool, wants_focus: bool },
    /// The open file is to be saved with another password.
    Protect { typed: String, repeated: String, wants_focus: bool },
}

/// What was chosen in the window.
enum Choice {
    Cancel,
    Unlock(PathBuf, String),
    /// `None` takes the protection away.
    Save(Option<String>),
}

impl App {
    /// Ask for the password of a file that cannot be opened without.
    pub(super) fn ask_for_password(&mut self, path: &Path, is_wrong: bool) {
        self.ctx.send_viewport_cmd(ViewportCommand::Focus);
        let path = path.to_path_buf();
        self.password_window = Some(PasswordWindow::Unlock { path, typed: String::new(), is_wrong, wants_focus: true });
    }

    /// Ask for a new password to save the open file with.
    pub(super) fn choose_password(&mut self) {
        // Or typing would go on behind the window.
        self.finish_edits();
        if self.open.is_some() {
            let (typed, repeated) = (String::new(), String::new());
            self.password_window = Some(PasswordWindow::Protect { typed, repeated, wants_focus: true });
        }
    }

    pub(super) fn show_password_window(&mut self) {
        // One question at a time.
        if self.confirm.is_some() || self.about.is_some() {
            return;
        }
        let Some(window) = &mut self.password_window else { return };
        let is_protected = self.open.as_ref().is_some_and(|o| o.pdf.has_password());
        let modal = egui::Modal::new(egui::Id::unique("password")).frame(theme::dialog(&self.ctx));
        let modal = modal.show(&self.ctx, |ui| {
            ui.set_width(360.0);
            match window {
                PasswordWindow::Unlock { path, typed, is_wrong, wants_focus } => {
                    unlock(ui, path, typed, *is_wrong, wants_focus)
                }
                PasswordWindow::Protect { typed, repeated, wants_focus } => {
                    protect(ui, typed, repeated, is_protected, wants_focus)
                }
            }
        });
        let choice = if modal.should_close() { Some(Choice::Cancel) } else { modal.inner };
        let Some(choice) = choice else { return };
        self.password_window = None;
        match choice {
            Choice::Cancel => {}
            // Asks again if it is wrong.
            Choice::Unlock(path, password) => self.open_protected(&path, Some(&password)),
            Choice::Save(password) => self.save_with(password),
        }
    }

    /// Asks for the place. The password only changes if the file really is saved.
    fn save_with(&mut self, password: Option<String>) {
        let Some(open) = &mut self.open else { return };
        let old = open.pdf.set_password(password);
        if !self.save_as()
            && let Some(open) = &mut self.open
        {
            open.pdf.set_password(old);
        }
    }
}

fn unlock(ui: &mut Ui, path: &Path, typed: &mut String, is_wrong: bool, wants_focus: &mut bool) -> Option<Choice> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    ui.heading(format!("“{name}” is protected"));
    ui.weak("Enter the password to open it.");
    ui.add_space(8.0);
    let is_entered = field(ui, typed, "Password", wants_focus);
    if is_wrong {
        ui.colored_label(ui.visuals().error_fg_color, "This password is wrong.");
    }
    ui.add_space(14.0);
    let can_open = !typed.is_empty();
    let mut choice = None;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let is_clicked = ui.add_enabled_ui(can_open, |ui| theme::primary(ui, "Open").clicked()).inner;
            if can_open && (is_clicked || is_entered) {
                choice = Some(Choice::Unlock(path.to_path_buf(), typed.clone()));
            }
            if ui.button("Cancel").clicked() {
                choice = Some(Choice::Cancel);
            }
        });
    });
    choice
}

fn protect(
    ui: &mut Ui,
    typed: &mut String,
    repeated: &mut String,
    is_protected: bool,
    wants_focus: &mut bool,
) -> Option<Choice> {
    ui.heading(if is_protected { "Change or remove password" } else { "Save with password" });
    ui.weak("The file is encrypted and only opens with this password. Nobody can recover it if you forget it.");
    ui.weak("Next, you choose the file name and the folder.");
    ui.add_space(8.0);
    // Enter in the first field goes on to the second one.
    let mut goes_on = field(ui, typed, "New password", wants_focus);
    let is_entered = field(ui, repeated, "Repeat the password", &mut goes_on);
    let is_same = typed == repeated;
    if !is_same && !repeated.is_empty() && !typed.starts_with(&repeated[..]) {
        ui.colored_label(ui.visuals().error_fg_color, "The passwords are different.");
    }
    ui.add_space(14.0);
    let can_set = is_same && !typed.is_empty();
    let mut choice = None;
    ui.horizontal(|ui| {
        if is_protected && ui.button("Save without password…").clicked() {
            choice = Some(Choice::Save(None));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let is_clicked = ui.add_enabled_ui(can_set, |ui| theme::primary(ui, "Save as…").clicked()).inner;
            if can_set && (is_clicked || is_entered) {
                choice = Some(Choice::Save(Some(typed.clone())));
            }
            if ui.button("Cancel").clicked() {
                choice = Some(Choice::Cancel);
            }
        });
    });
    choice
}

/// A field that hides what is typed. Returns true once Enter was pressed in it.
fn field(ui: &mut Ui, text: &mut String, hint: &str, wants_focus: &mut bool) -> bool {
    let edit = egui::TextEdit::singleline(text).password(true).hint_text(hint.to_owned());
    let r = ui.add(edit.id_salt(hint).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(9, 6)));
    if std::mem::take(wants_focus) {
        r.request_focus();
    }
    if r.has_focus() {
        theme::paint_focus(ui, r.rect);
    }
    r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}
