//! Looks for a newer version on GitHub and offers it: on a Mac and on Windows it is
//! installed with one click, see `install`, elsewhere the download opens in the browser.
//!
//! The address comes from `repository` in Cargo.toml. Without one there is
//! nothing to look for, and the interface does not offer it.

use super::install::Installer;
use super::{App, Next, theme};
use anyhow::{Context as _, Result, bail};
use eframe::egui::{self, OpenUrl, Ui};
use std::process::Command;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

pub type Version = [u32; 3];

/// Seconds until the user can search again after there was nothing newer.
const PAUSE: f64 = 5.0;

/// Where new versions come from. Tests replace it.
#[derive(Clone, Copy)]
pub struct Source {
    pub repository: &'static str,
    /// The newest version in a repository, `None` before the first release.
    pub latest: fn(&str) -> Result<Option<Version>>,
}

/// Why updates are looked for.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Reason {
    Daily,
    /// The user clicked the button and expects an answer in any case.
    Asked,
}

struct Check {
    result: Receiver<Result<Option<Version>>>,
    reason: Reason,
}

/// How far the installation of a newer version is.
enum Installation {
    Running(Receiver<Result<()>>),
    Done,
    /// With the reason.
    Failed(String),
}

/// What can be done about a newer version.
#[derive(Clone, Copy, PartialEq)]
enum Offer {
    Download,
    Install,
    /// Nothing, it is being installed.
    Wait,
    Restart,
    /// It could not be installed from here.
    CopyCommand,
}

pub struct Updates {
    pub source: Source,
    /// `None` if new versions have to be downloaded in the browser.
    pub installer: Option<Installer>,
    installation: Option<Installation>,
    check: Option<Check>,
    newer: Option<Version>,
    /// The user does not want to be reminded of it now.
    later: bool,
    /// How the last search ended: the reason if it failed.
    ended: Option<Result<(), String>>,
    /// When the button for another search works again.
    paused_until: Option<f64>,
}

impl Default for Updates {
    fn default() -> Self {
        let source = Source { repository: env!("CARGO_PKG_REPOSITORY"), latest: latest_on_github };
        Self {
            source,
            installer: Installer::find(),
            installation: None,
            check: None,
            newer: None,
            later: false,
            ended: None,
            paused_until: None,
        }
    }
}

impl Updates {
    pub fn is_idle(&self) -> bool {
        self.check.is_none() && !self.is_installing()
    }

    fn is_installing(&self) -> bool {
        matches!(self.installation, Some(Installation::Running(_)))
    }

    fn offer(&self) -> Offer {
        match &self.installation {
            None if self.installer.is_none() => Offer::Download,
            None => Offer::Install,
            Some(Installation::Running(_)) => Offer::Wait,
            Some(Installation::Done) => Offer::Restart,
            Some(Installation::Failed(_)) => Offer::CopyCommand,
        }
    }
}

/// Reads "1.2.3" and "v1.2.3".
pub(super) fn parse(version: &str) -> Option<Version> {
    let mut parts = version.trim().trim_start_matches('v').split('.').map(|n| n.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

pub(super) fn text(version: Version) -> String {
    version.map(|n| n.to_string()).join(".")
}

pub(super) fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

fn latest_page(repository: &str) -> String {
    format!("{}/releases/latest", repository.trim_end_matches('/'))
}

/// GitHub forwards ".../releases/latest" to the page of the newest release, so
/// its address says the version.
fn latest_on_github(repository: &str) -> Result<Option<Version>> {
    let mut curl = curl();
    curl.args(["--head", "--max-time", "10"]).arg(latest_page(repository));
    version_in(&answer(curl)?)
}

/// `curl` is part of macOS and Windows. It still needs an address.
pub(super) fn curl() -> Command {
    let mut curl = Command::new("curl");
    curl.args(["--silent", "--show-error", "--fail", "--proto", "=https"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        curl.creation_flags(CREATE_NO_WINDOW);
    }
    curl
}

/// Waits for `curl`. If it fails, the error is what it said.
pub(super) fn answer(mut curl: Command) -> Result<String> {
    let answer = curl.output().context("curl cannot be started")?;
    if !answer.status.success() {
        bail!("{}", String::from_utf8_lossy(&answer.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&answer.stdout).into_owned())
}

/// The version in the address that the headers of an answer forward to.
fn version_in(headers: &str) -> Result<Option<Version>> {
    let mut fields = headers.lines().filter_map(|l| l.split_once(':'));
    let (_, address) = fields.find(|(name, _)| name.eq_ignore_ascii_case("location")).context("unexpected answer")?;
    // Without a release it leads to the empty list of releases.
    let Some((_, tag)) = address.split_once("/releases/tag/") else { return Ok(None) };
    parse(tag).map(Some).with_context(|| format!("“{}” is not a version", tag.trim()))
}

impl App {
    /// Called at the start: looks for updates once a day, unless turned off.
    pub fn look_for_updates_daily(&mut self) {
        if self.settings.look_for_updates && self.settings.updates_checked != today() {
            self.look_for_updates(Reason::Daily);
        }
    }

    pub(super) fn look_for_updates(&mut self, reason: Reason) {
        let source = self.updates.source;
        if source.repository.is_empty() || !self.updates.is_idle() {
            return;
        }
        let (send, result) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            // Nobody listens any more if the app was closed meanwhile.
            let _ = send.send((source.latest)(source.repository));
            ctx.request_repaint();
        });
        self.updates.check = Some(Check { result, reason });
        // It may work now.
        self.updates.installation.take_if(|i| matches!(i, Installation::Failed(_)));
    }

    fn install_update(&mut self, version: Version) {
        let Some(installer) = self.updates.installer else { return };
        let (send, result) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            // Nobody listens any more if the app was closed meanwhile.
            let _ = send.send((installer.install)(version));
            ctx.request_repaint();
        });
        self.updates.installation = Some(Installation::Running(result));
    }

    fn poll_installation(&mut self) {
        let Some(Installation::Running(result)) = &self.updates.installation else { return };
        self.updates.installation = Some(match result.try_recv() {
            Ok(Ok(())) => Installation::Done,
            Ok(Err(e)) => Installation::Failed(format!("{e:#}")),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Installation::Failed("it was interrupted".into()),
        });
        self.updates.later = false;
    }

    /// The running version still has to close after this.
    pub(super) fn start_new_version(&self) -> Result<()> {
        let installer = self.updates.installer.context("there is nothing to start")?;
        (installer.restart)(&self.open_paths())
    }

    fn accept(&mut self, offer: Offer, version: Version) {
        match offer {
            Offer::Download => self.ctx.open_url(OpenUrl::new_tab(latest_page(self.updates.source.repository))),
            Offer::Install => self.install_update(version),
            Offer::Wait => {}
            Offer::Restart => self.start(Next::Restart),
            Offer::CopyCommand => {
                let Some(installer) = self.updates.installer else { return };
                self.ctx.copy_text(installer.command.into());
                self.notify("Copied. Quit the app, paste this into the Terminal and press Enter. Then open the app again.");
            }
        }
    }

    pub(super) fn poll_updates(&mut self) {
        self.poll_installation();
        let Some(check) = &self.updates.check else { return };
        let by_user = check.reason == Reason::Asked;
        // "About" shows the answer itself.
        let asked = by_user && self.about.is_none();
        let result = match check.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("the search was interrupted")),
        };
        self.updates.check = None;
        self.updates.paused_until = None;
        self.updates.ended = Some(result.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")));
        match result {
            Ok(latest) => {
                self.settings.updates_checked = today();
                self.settings.save();
                self.updates.newer = latest.filter(|v| Some(*v) > parse(env!("CARGO_PKG_VERSION")));
                self.updates.later = false;
                if by_user && self.updates.newer.is_none() {
                    self.updates.paused_until = Some(self.ctx.input(|i| i.time) + PAUSE);
                }
                if asked && self.updates.newer.is_none() {
                    self.confirm_success(concat!("You already have the latest version, ", env!("CARGO_PKG_VERSION"), "."));
                }
            }
            // Being offline at the start is nothing to bother the user with.
            Err(e) if asked => self.error(e.context("Could not look for updates")),
            Err(_) => {}
        }
    }

    /// The text of the button that looks for updates, and whether it can be
    /// clicked. It counts down for a moment after there was nothing newer.
    fn search_button(&self) -> (String, bool) {
        if self.updates.is_installing() {
            return ("Installing…".into(), false);
        }
        if self.updates.check.is_some() {
            return ("Checking…".into(), false);
        }
        let left = self.updates.paused_until.map_or(0.0, |t| t - self.ctx.input(|i| i.time));
        if left <= 0.0 {
            return ("Check for updates".into(), true);
        }
        let seconds = left.ceil();
        // When the next number is due.
        self.ctx.request_repaint_after_secs((left - seconds + 1.0) as f32 + 0.01);
        (format!("Check again in {seconds} s"), false)
    }

    /// What a click on the button of an offer does, or why it is needed.
    fn explain(&self, offer: Offer) -> String {
        match offer {
            Offer::Download => latest_page(self.updates.source.repository),
            Offer::Install => "Installs it in the background".into(),
            Offer::Wait => String::new(),
            Offer::Restart => "Closes the app and opens it again with your files".into(),
            Offer::CopyCommand => match &self.updates.installation {
                Some(Installation::Failed(reason)) => format!("Could not install it: {reason}"),
                _ => String::new(),
            },
        }
    }

    /// A line below the toolbar once there is a newer version.
    pub(super) fn update_bar(&mut self, ui: &mut Ui) {
        let Some(version) = self.updates.newer.filter(|_| !self.updates.later) else { return };
        let frame = egui::Frame::new().fill(theme::palette(ui).tint).inner_margin(egui::Margin::symmetric(16, 7));
        egui::Panel::top("update").frame(frame).show(ui, |ui| {
            // As high as a button, so that everything shares one center line.
            let height = ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y;
            ui.spacing_mut().interact_size.y = height;
            ui.horizontal(|ui| {
                let number = text(version);
                let offer = self.updates.offer();
                let (message, button) = match offer {
                    Offer::Download => (format!("Version {number} is available."), "Download"),
                    Offer::Install => (format!("Version {number} is available."), "Update"),
                    Offer::Wait => {
                        ui.spinner();
                        ui.label(format!("Installing version {number}…"));
                        return;
                    }
                    Offer::Restart => (format!("Version {number} is ready."), "Restart"),
                    Offer::CopyCommand => (format!("Version {number} could not be installed."), "Copy command"),
                };
                ui.label(message);
                if theme::primary(ui, button).on_hover_text(self.explain(offer)).clicked() {
                    self.accept(offer, version);
                }
                if ui.add(theme::quiet("Later")).clicked() {
                    self.updates.later = true;
                }
            });
        });
    }

    /// Whether there is a newer version, in the window "About RusticPDF".
    pub(super) fn update_status(&mut self, ui: &mut Ui) {
        if self.updates.source.repository.is_empty() {
            return;
        }
        if self.updates.check.is_some() && !self.updates.is_installing() {
            ui.label("Checking for updates…");
            return;
        }
        if let Some(version) = self.updates.newer {
            let number = text(version);
            let offer = self.updates.offer();
            let (message, button) = match offer {
                Offer::Download => (format!("Version {number} is ready to download."), "Download latest version"),
                Offer::Install => (format!("Version {number} is ready to install."), "Update now"),
                Offer::Wait => {
                    theme::centered_row(ui, "installing", |ui| {
                        ui.spinner();
                        ui.label(format!("Installing version {number}…"));
                    });
                    return;
                }
                Offer::Restart => (format!("Version {number} is ready to use."), "Restart now"),
                Offer::CopyCommand => (self.explain(offer), "Copy command for the Terminal"),
            };
            ui.strong(message);
            if theme::primary(ui, button).on_hover_text(self.explain(offer)).clicked() {
                self.accept(offer, version);
            }
            return;
        }
        match &self.updates.ended {
            Some(Ok(())) => theme::centered_row(ui, "latest", |ui| {
                let p = theme::palette(ui);
                theme::check_mark(ui, p.primary, p.on_primary);
                ui.label("You already have the latest version.");
            }),
            Some(Err(e)) => _ = ui.colored_label(ui.visuals().error_fg_color, format!("Could not look for updates: {e}")),
            None => {}
        }
        let (label, enabled) = self.search_button();
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            self.look_for_updates(Reason::Asked);
        }
    }

    /// The version and the settings for updates, on the welcome screen.
    pub(super) fn update_settings(&mut self, ui: &mut Ui) {
        ui.weak(concat!("Version ", env!("CARGO_PKG_VERSION")));
        if ui.add(theme::quiet("About RusticPDF")).clicked() {
            self.open_about();
        }
        if self.updates.source.repository.is_empty() {
            return;
        }
        let (label, enabled) = self.search_button();
        if ui.add_enabled(enabled, theme::quiet(label)).clicked() {
            self.look_for_updates(Reason::Asked);
        }
        let daily = theme::checkbox(ui, &mut self.settings.look_for_updates, "Check once a day");
        if daily.on_hover_text("Asks GitHub for the newest version. Nothing about your files is sent.").changed() {
            self.settings.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_number() {
        assert_eq!(parse("v1.2.3"), Some([1, 2, 3]));
        assert!(parse("0.10.0") > parse("0.9.9"));
        assert!(parse(env!("CARGO_PKG_VERSION")).is_some());
        for wrong in ["", "1.2", "1.2.3.4", "1.2.3-beta", "next"] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_answer_of_github_is_understood() {
        let to = |address: &str| version_in(&format!("HTTP/2 302 \r\nserver: github.com\r\nLocation: {address}\r\n\r\n"));
        assert_eq!(to("https://github.com/a/b/releases/tag/v0.2.0").unwrap(), Some([0, 2, 0]));
        assert_eq!(to("https://github.com/a/b/releases").unwrap(), None);
        assert!(to("https://github.com/a/b/releases/tag/nightly").is_err());
        assert!(version_in("HTTP/2 200 \r\n\r\n").is_err());
    }

    /// Needs the internet: `cargo test -- --ignored github`.
    #[test]
    #[ignore = "needs the internet"]
    fn github_answers_as_expected() {
        assert!(latest_on_github("https://github.com/BurntSushi/ripgrep").unwrap() >= Some([14, 0, 0]));
        assert!(latest_on_github("https://github.com/rust-lang/this-does-not-exist").is_err());
    }
}
