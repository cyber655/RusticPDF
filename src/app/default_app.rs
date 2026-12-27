//! Offers to make this the app that opens all PDFs: in a window at the start,
//! and in the window "Settings".
//!
//! macOS and Linux let an app change that. Windows leaves it to the user, so
//! there the right page of its settings opens.

use super::updates::today;
use super::{App, theme};
use anyhow::{Result, anyhow};
use eframe::egui::{self, Align, Layout, Ui};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// What the operating system offers for this. Tests use their own.
#[derive(Clone, Copy)]
pub struct System {
    /// Whether PDFs open with this app already.
    pub is_default: fn() -> bool,
    /// Returns false if the system asked the user, who said no.
    pub make_default: fn() -> Result<bool>,
    /// That only opens the settings, where the user has to choose the app.
    pub opens_settings: bool,
}

enum Step {
    /// Finding out whether there is something to ask.
    Checking(Receiver<bool>),
    Asking,
    Changing(Receiver<Result<Outcome>>),
}

enum Outcome {
    NothingToDo,
    Changed,
    Declined,
    SettingsOpened,
}

#[derive(Clone, Copy)]
enum Answer {
    Yes,
    NotNow,
    Never,
}

pub struct DefaultApp {
    /// `None` if the system does not know the app, such as while developing.
    pub system: Option<System>,
    step: Option<Step>,
}

impl Default for DefaultApp {
    fn default() -> Self {
        Self { system: native::find(), step: None }
    }
}

impl DefaultApp {
    /// Whether nothing is going on in the background.
    pub fn is_idle(&self) -> bool {
        matches!(self.step, None | Some(Step::Asking))
    }

    pub fn is_asking(&self) -> bool {
        matches!(self.step, Some(Step::Asking))
    }
}

/// In the settings instead of the day of the last question.
const NEVER: &str = "never";

impl App {
    /// Called at the start: asks unless this is the default app already. Every
    /// PDF may start the app once more, so it asks at most once a day.
    pub fn offer_as_default(&mut self) {
        let Some(system) = self.default_app.system else { return };
        let asked = &self.settings.default_app_asked;
        if *asked != NEVER && *asked != today() {
            self.default_app.step = Some(Step::Checking(self.in_background(system.is_default)));
        }
    }

    pub(super) fn become_default(&mut self) {
        let Some(system) = self.default_app.system else { return };
        let change = move || {
            if (system.is_default)() {
                return Ok(Outcome::NothingToDo);
            }
            Ok(match (system.make_default)()? {
                false => Outcome::Declined,
                true if system.opens_settings => Outcome::SettingsOpened,
                true => Outcome::Changed,
            })
        };
        self.default_app.step = Some(Step::Changing(self.in_background(change)));
    }

    /// The system may take a moment to answer, or ask the user first.
    pub(super) fn in_background<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
        let (send, result) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            // Nobody listens any more if the app was closed meanwhile.
            let _ = send.send(work());
            ctx.request_repaint();
        });
        result
    }

    pub(super) fn poll_default_app(&mut self) {
        match &self.default_app.step {
            None | Some(Step::Asking) => {}
            Some(Step::Checking(is_default)) => match is_default.try_recv() {
                Ok(false) => self.ask_to_be_default(),
                Err(TryRecvError::Empty) => {}
                Ok(true) | Err(TryRecvError::Disconnected) => self.default_app.step = None,
            },
            Some(Step::Changing(outcome)) => {
                let outcome = match outcome.try_recv() {
                    Ok(outcome) => outcome,
                    Err(TryRecvError::Empty) => return,
                    Err(TryRecvError::Disconnected) => Err(anyhow!("it was interrupted")),
                };
                self.default_app.step = None;
                match outcome {
                    Ok(Outcome::NothingToDo) => self.confirm_success("PDFs already open with RusticPDF."),
                    Ok(Outcome::Changed) => self.confirm_success("PDFs now open with RusticPDF."),
                    Ok(Outcome::Declined) => {
                        self.notify("Nothing has changed. PDFs open with the same app as before.");
                    }
                    Ok(Outcome::SettingsOpened) => self.notify("Choose RusticPDF for .pdf files in the settings."),
                    Err(e) => self.error(e.context("Could not make RusticPDF the default PDF app")),
                }
            }
        }
    }

    fn ask_to_be_default(&mut self) {
        // Or typing would go on behind the window.
        self.finish_edits();
        self.default_app.step = Some(Step::Asking);
        self.settings.default_app_asked = today();
        self.settings.save();
    }

    pub(super) fn default_app_window(&mut self) {
        // One question at a time, and this one can wait.
        if !self.default_app.is_asking() || self.has_urgent_window() {
            return;
        }
        let Some(system) = self.default_app.system else { return };
        let modal = egui::Modal::new(egui::Id::unique("default-app")).frame(theme::dialog(&self.ctx));
        let modal = modal.show(&self.ctx, |ui| {
            ui.set_width(400.0);
            question(ui, system.opens_settings)
        });
        let answer = if modal.should_close() { Some(Answer::NotNow) } else { modal.inner };
        let Some(answer) = answer else { return };
        self.default_app.step = None;
        match answer {
            Answer::Yes => self.become_default(),
            Answer::NotNow => {}
            Answer::Never => {
                self.settings.default_app_asked = NEVER.into();
                self.settings.save();
                self.notify("You can still change it in the settings.");
            }
        }
    }
}

fn question(ui: &mut Ui, opens_settings: bool) -> Option<Answer> {
    ui.heading("Make RusticPDF your default PDF app?");
    ui.weak(if opens_settings {
        "The settings of Windows open next. Choose RusticPDF for .pdf files there."
    } else {
        "PDFs then open with RusticPDF when you double-click them."
    });
    ui.add_space(14.0);
    let mut answer = None;
    ui.horizontal(|ui| {
        if ui.button("Never show again").clicked() {
            answer = Some(Answer::Never);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::primary(ui, if opens_settings { "Open settings" } else { "Set as default" }).clicked() {
                answer = Some(Answer::Yes);
            }
            if ui.button("Not now").clicked() {
                answer = Some(Answer::NotNow);
            }
        });
    });
    answer
}

#[cfg(target_os = "macos")]
mod native {
    use super::System;
    use crate::app::install::running_app;
    use anyhow::{Context as _, Result, bail};
    use block2::RcBlock;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSCocoaErrorDomain, NSError, NSFileReadUnknownError, NSURL, NSUserCancelledError};
    use objc2_uniform_type_identifiers::{UTType, UTTypePDF};
    use std::sync::mpsc::channel;

    pub fn find() -> Option<System> {
        running_app().map(|_| System { is_default, make_default, opens_settings: false })
    }

    fn pdf() -> &'static UTType {
        // SAFETY: a constant of macOS, which never changes it.
        unsafe { UTTypePDF }
    }

    fn is_default() -> bool {
        let chosen = NSWorkspace::sharedWorkspace().URLForApplicationToOpenContentType(pdf());
        let Some(chosen) = chosen.and_then(|url| url.to_file_path()) else { return false };
        // Only the name: if there are several copies of the app, macOS picks one.
        running_app().is_some_and(|app| app.file_name() == chosen.file_name())
    }

    fn make_default() -> Result<bool> {
        let app = running_app().context("the app is no longer there")?;
        let app = NSURL::from_directory_path(app).context("the app is in a folder with an unusual name")?;
        let (send, answer) = channel();
        let done = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: null, or an error that macOS keeps during this call.
            let error = unsafe { error.as_ref() };
            let _ = send.send(match error {
                None => Ok(true),
                Some(error) if is_refusal(error) => Ok(false),
                Some(error) => Err(error.localizedDescription().to_string()),
            });
        });
        NSWorkspace::sharedWorkspace().setDefaultApplicationAtURL_toOpenContentType_completionHandler(
            &app,
            pdf(),
            Some(&*done),
        );
        // Then the wait below also ends if macOS forgets to answer.
        drop(done);
        match answer.recv() {
            Ok(Ok(is_changed)) => Ok(is_changed),
            Ok(Err(error)) => bail!("{error}"),
            Err(_) => bail!("macOS did not answer"),
        }
    }

    /// If the user says no when macOS asks, it reports "The file couldn’t be opened".
    fn is_refusal(error: &NSError) -> bool {
        // SAFETY: a constant of macOS, which never changes it.
        let cocoa = unsafe { NSCocoaErrorDomain };
        *error.domain() == *cocoa && [NSFileReadUnknownError, NSUserCancelledError].contains(&error.code())
    }
}

#[cfg(windows)]
mod native {
    use super::System;
    use anyhow::{Result, bail};
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
    use windows_sys::Win32::UI::Shell::{ASSOCF_NONE, ASSOCSTR_EXECUTABLE, AssocQueryStringW, ShellExecuteW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    // Both names come from the installer, see bundle-windows.iss.
    const KIND: &str = "RusticPDF.pdf";
    /// The page of this app in Windows 11. Windows 10 shows the one for all apps.
    const SETTINGS: &str = "ms-settings:defaultapps?registeredAppUser=RusticPDF";

    /// The version without an installer is not in the settings of Windows.
    pub fn find() -> Option<System> {
        is_opened_here(KIND).then_some(System { is_default, make_default, opens_settings: true })
    }

    fn is_default() -> bool {
        is_opened_here(".pdf")
    }

    fn is_opened_here(kind: &str) -> bool {
        let this = std::env::current_exe().and_then(|p| p.canonicalize());
        let that = program_for(kind).and_then(|p| p.canonicalize().ok());
        this.is_ok_and(|this| that == Some(this))
    }

    /// The program that opens files of this kind.
    fn program_for(kind: &str) -> Option<PathBuf> {
        let kind = wide(kind);
        let mut path = [0; 1024];
        let mut length = path.len() as u32;
        // SAFETY: the kind ends with a zero, and the length is the one of the path.
        let result = unsafe {
            AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_EXECUTABLE, kind.as_ptr(), null(), path.as_mut_ptr(), &mut length)
        };
        let end = path.iter().position(|c| *c == 0)?;
        (result == 0).then(|| OsString::from_wide(&path[..end]).into())
    }

    fn make_default() -> Result<bool> {
        let page = wide(SETTINGS);
        // SAFETY: the address ends with a zero, and everything else may be missing.
        // This thread is only for this, so nobody else has prepared it.
        let result = unsafe {
            CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
            ShellExecuteW(null_mut(), null(), page.as_ptr(), null(), null(), SW_SHOWNORMAL)
        };
        // As documented, everything above that is a success.
        if result as usize <= 32 {
            bail!("the settings of Windows do not open");
        }
        Ok(true)
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod native {
    use super::System;
    use anyhow::{Context as _, Result, bail};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::{env, fs};

    /// The entry in the menu of apps. The .deb installs it for all users.
    const ENTRY: &str = "RusticPDF.desktop";
    const PDF: &str = "application/pdf";

    pub fn find() -> Option<System> {
        // Only the finished app has this next to it.
        let is_finished = env::current_exe().ok()?.with_file_name("libpdfium.so").is_file();
        is_finished.then_some(System { is_default, make_default, opens_settings: false })
    }

    /// Part of nearly every desktop, such as GNOME, KDE, Cinnamon and Xfce.
    fn xdg_mime(arguments: &[&str]) -> Result<String> {
        let answer = Command::new("xdg-mime").args(arguments).output();
        let answer = answer.context("“xdg-mime” cannot be started. Install the package “xdg-utils”")?;
        if !answer.status.success() {
            bail!("xdg-mime: {}", String::from_utf8_lossy(&answer.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&answer.stdout).trim().into())
    }

    fn is_default() -> bool {
        xdg_mime(&["query", "default", PDF]).is_ok_and(|app| app == ENTRY) && (is_in_menu() || is_own_entry_right())
    }

    fn make_default() -> Result<bool> {
        if !is_in_menu() {
            add_entry()?;
        }
        xdg_mime(&["default", ENTRY, PDF]).map(|_| true)
    }

    /// Whether the app is installed for all users.
    fn is_in_menu() -> bool {
        let shared = env::var_os("XDG_DATA_DIRS").filter(|v| !v.is_empty());
        let shared = shared.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        env::split_paths(&shared).any(|f| f.join("applications").join(ENTRY).is_file())
    }

    /// Where the entry of the version without an installer is, only for this user.
    fn own_entry() -> Option<PathBuf> {
        let folder = |name| env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let data = folder("XDG_DATA_HOME").or_else(|| Some(folder("HOME")?.join(".local/share")))?;
        Some(data.join("applications").join(ENTRY))
    }

    /// Not if the app has been moved since.
    fn is_own_entry_right() -> bool {
        let written = own_entry().and_then(|file| fs::read_to_string(file).ok());
        written.is_some() && written == env::current_exe().ok().and_then(|app| entry(&app))
    }

    fn add_entry() -> Result<()> {
        let file = own_entry().context("there is no home folder")?;
        let entry = entry(&env::current_exe()?).context("the app is in a folder with special characters")?;
        fs::create_dir_all(file.parent().context("there is no menu of apps")?)?;
        fs::write(file, entry).context("the app cannot be added to the menu of apps")
    }

    /// The entry of the .deb, but for an app that can be anywhere.
    fn entry(app: &Path) -> Option<String> {
        let icon = app.with_file_name("icon.png");
        let (app, icon) = (app.to_str()?, icon.to_str()?);
        // They have a meaning in these files.
        if app.contains(['"', '`', '$', '\\', '%', '\n']) {
            return None;
        }
        let text = include_str!("../../assets/RusticPDF.desktop");
        let text = text.replace("Exec=rusticpdf", &format!("Exec=\"{app}\""));
        Some(text.replace("Icon=rusticpdf", &format!("Icon={icon}")))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_entry_starts_the_app_where_it_is() {
            let text = entry("/home/me/My Apps/RusticPDF/rusticpdf".as_ref()).unwrap();
            let has = |line: &str| text.lines().any(|l| l == line);
            assert!(has("Exec=\"/home/me/My Apps/RusticPDF/rusticpdf\" %F"));
            assert!(has("Icon=/home/me/My Apps/RusticPDF/icon.png"));
            assert!(has("MimeType=application/pdf;"));
            assert!(entry("/home/me/100%/rusticpdf".as_ref()).is_none());
        }
    }
}
