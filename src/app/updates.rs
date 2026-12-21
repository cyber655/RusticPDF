//! Looks for a newer version on GitHub. It only tells the user about it: the
//! download is opened in the browser.
//!
//! The address comes from `repository` in Cargo.toml. Without one there is
//! nothing to look for, and the interface does not offer it.

use super::{ACCENT, App};
use anyhow::{Context as _, Result, bail};
use eframe::egui::{self, Color32, OpenUrl, RichText, Ui};
use std::process::Command;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

pub type Version = [u32; 3];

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

pub struct Updates {
    pub source: Source,
    check: Option<Check>,
    newer: Option<Version>,
    /// The user does not want to be reminded of it now.
    later: bool,
    /// How the last search ended: the reason if it failed.
    ended: Option<Result<(), String>>,
}

impl Default for Updates {
    fn default() -> Self {
        let source = Source { repository: env!("CARGO_PKG_REPOSITORY"), latest: latest_on_github };
        Self { source, check: None, newer: None, later: false, ended: None }
    }
}

impl Updates {
    pub fn is_idle(&self) -> bool {
        self.check.is_none()
    }
}

/// Reads "1.2.3" and "v1.2.3".
fn parse(version: &str) -> Option<Version> {
    let mut parts = version.trim().trim_start_matches('v').split('.').map(|n| n.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

fn text(version: Version) -> String {
    version.map(|n| n.to_string()).join(".")
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

fn latest_page(repository: &str) -> String {
    format!("{}/releases/latest", repository.trim_end_matches('/'))
}

/// GitHub forwards ".../releases/latest" to the page of the newest release, so
/// its address says the version. `curl` is part of macOS and Windows.
fn latest_on_github(repository: &str) -> Result<Option<Version>> {
    let mut curl = Command::new("curl");
    curl.args(["--silent", "--show-error", "--fail", "--head", "--max-time", "10", "--proto", "=https"]);
    curl.arg(latest_page(repository));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        curl.creation_flags(CREATE_NO_WINDOW);
    }
    let answer = curl.output().context("curl cannot be started")?;
    if !answer.status.success() {
        bail!("{}", String::from_utf8_lossy(&answer.stderr).trim());
    }
    version_in(&String::from_utf8_lossy(&answer.stdout))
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
        if source.repository.is_empty() || self.updates.check.is_some() {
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
    }

    pub(super) fn poll_updates(&mut self) {
        let Some(check) = &self.updates.check else { return };
        // "About" shows the answer itself.
        let asked = check.reason == Reason::Asked && self.about.is_none();
        let result = match check.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("the search was interrupted")),
        };
        self.updates.check = None;
        self.updates.ended = Some(result.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")));
        match result {
            Ok(latest) => {
                self.settings.updates_checked = today();
                self.settings.save();
                self.updates.newer = latest.filter(|v| Some(*v) > parse(env!("CARGO_PKG_VERSION")));
                self.updates.later = false;
                if asked && self.updates.newer.is_none() {
                    self.notify(concat!("You have the newest version, ", env!("CARGO_PKG_VERSION"), "."));
                }
            }
            // Being offline at the start is nothing to bother the user with.
            Err(e) if asked => self.error(e.context("Could not look for updates")),
            Err(_) => {}
        }
    }

    /// A line below the toolbar once there is a newer version.
    pub(super) fn update_bar(&mut self, ui: &mut Ui) {
        let Some(version) = self.updates.newer.filter(|_| !self.updates.later) else { return };
        egui::Panel::top("update").show(ui, |ui| {
            ui.add_space(3.0);
            // As high as a button, so that everything shares one center line.
            let height = ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y;
            ui.spacing_mut().interact_size.y = height;
            ui.horizontal(|ui| {
                ui.label(format!("Version {} is available.", text(version)));
                let download = egui::Button::new(RichText::new("Download").color(Color32::WHITE)).fill(ACCENT);
                let page = latest_page(self.updates.source.repository);
                if ui.add(download).on_hover_text(&page).clicked() {
                    self.ctx.open_url(OpenUrl::new_tab(page));
                }
                if ui.button("Later").clicked() {
                    self.updates.later = true;
                }
            });
            ui.add_space(3.0);
        });
    }

    /// Whether there is a newer version, in the window "About RusticPDF".
    pub(super) fn update_status(&mut self, ui: &mut Ui) {
        if self.updates.source.repository.is_empty() {
            return;
        }
        if !self.updates.is_idle() {
            ui.label("Checking for updates…");
            return;
        }
        if let Some(version) = self.updates.newer {
            ui.strong(format!("Version {} is ready to download.", text(version)));
            let download = egui::Button::new(RichText::new("Download latest version").color(Color32::WHITE)).fill(ACCENT);
            let page = latest_page(self.updates.source.repository);
            if ui.add(download).on_hover_text(&page).clicked() {
                self.ctx.open_url(OpenUrl::new_tab(page));
            }
            return;
        }
        match &self.updates.ended {
            Some(Ok(())) => _ = ui.label("You have the newest version."),
            Some(Err(e)) => _ = ui.colored_label(ui.visuals().error_fg_color, format!("Could not look for updates: {e}")),
            None => {}
        }
        if ui.button("Check for updates").clicked() {
            self.look_for_updates(Reason::Asked);
        }
    }

    /// The version and the settings for updates, on the welcome screen.
    pub(super) fn update_settings(&mut self, ui: &mut Ui) {
        ui.weak(concat!("Version ", env!("CARGO_PKG_VERSION")));
        if ui.button("About RusticPDF").clicked() {
            self.open_about();
        }
        if self.updates.source.repository.is_empty() {
            return;
        }
        let idle = self.updates.is_idle();
        let label = if idle { "Check for updates" } else { "Checking…" };
        if ui.add_enabled(idle, egui::Button::new(label)).clicked() {
            self.look_for_updates(Reason::Asked);
        }
        let daily = ui.checkbox(&mut self.settings.look_for_updates, "Check once a day");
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
