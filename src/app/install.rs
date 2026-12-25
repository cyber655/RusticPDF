//! Installs a newer version on a Mac with one click. A download in the browser
//! would be blocked by macOS, because the app is not signed by Apple.
//!
//! It uses what the app was installed with: Homebrew, or `install-macos.sh`.

use super::updates::Version;
use anyhow::Result;
use std::path::PathBuf;

/// How the running app can be replaced. Tests use their own.
#[derive(Clone, Copy)]
pub struct Installer {
    /// Puts this version, or a newer one, in the place of the running app.
    pub install: fn(Version) -> Result<()>,
    /// Starts the app once more, with these files. The running one has to close.
    pub restart: fn(&[PathBuf]) -> Result<()>,
    /// Does the same in the terminal, if it does not work from here.
    pub command: &'static str,
}

impl Installer {
    /// `None` if the user has to download new versions in the browser.
    #[cfg(not(target_os = "macos"))]
    pub fn find() -> Option<Self> {
        None
    }

    #[cfg(target_os = "macos")]
    pub fn find() -> Option<Self> {
        let app = mac::running_app()?;
        let (install, command): (fn(Version) -> Result<()>, _) = if mac::is_from_homebrew(&app) {
            (mac::install_with_homebrew, "brew upgrade rusticpdf")
        } else {
            let command = "curl -fsSL https://raw.githubusercontent.com/cyber655/rusticpdf/main/install-macos.sh | sh";
            (mac::install_with_script, command)
        };
        Some(Self { install, restart: mac::restart, command })
    }
}

#[cfg(target_os = "macos")]
pub(super) use mac::running_app;

#[cfg(target_os = "macos")]
mod mac {
    use super::Version;
    use crate::app::updates;
    use anyhow::{Context as _, Result, bail};
    use std::fs::{self, File};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    const APP: &str = "RusticPDF.app";
    const HOMEBREW: &str = "/opt/homebrew/bin/brew";
    const HOMEBREW_CASK: &str = "/opt/homebrew/Caskroom/rusticpdf";

    /// The folder "RusticPDF.app" if it can be replaced. It is not there while
    /// developing, and cannot be replaced if the app was started from its .dmg
    /// or if macOS runs a copy of it because it was just downloaded.
    pub fn running_app() -> Option<PathBuf> {
        let program = std::env::current_exe().ok()?.canonicalize().ok()?;
        let app = program.ancestors().nth(3)?;
        let in_place = !app.starts_with("/Volumes") && !app.components().any(|c| c.as_os_str() == "AppTranslocation");
        (in_place && app.file_name()? == APP).then(|| app.to_path_buf())
    }

    /// Homebrew keeps a link to each app it has installed.
    pub fn is_from_homebrew(app: &Path) -> bool {
        let Ok(versions) = fs::read_dir(HOMEBREW_CASK) else { return false };
        versions.flatten().any(|v| v.path().join(APP).canonicalize().is_ok_and(|a| a == app))
    }

    pub fn install_with_homebrew(version: Version) -> Result<()> {
        let brew = |arguments: &[&str]| {
            let mut brew = Command::new(HOMEBREW);
            brew.args(arguments);
            // Only this app, without questions and without tidying up others.
            for setting in ["HOMEBREW_NO_ASK", "HOMEBREW_NO_AUTO_UPDATE", "HOMEBREW_NO_INSTALL_CLEANUP"] {
                brew.env(setting, "1");
            }
            run(brew)
        };
        // Also fails if only the list of some other apps cannot be updated. The
        // check of the version below tells whether it matters.
        let updated = brew(&["update", "--quiet"]);
        brew(&["upgrade", "--cask", "cyber655/tap/rusticpdf"])?;
        if installed_version()? < version {
            updated?;
            bail!("Homebrew does not have this version yet. Try again in a few minutes.");
        }
        Ok(())
    }

    pub fn install_with_script(version: Version) -> Result<()> {
        let app = running_app().context("the app is no longer there")?;
        let mut script = Command::new("/bin/sh");
        script.args(["-c", include_str!("../../install-macos.sh"), "install-macos.sh"]);
        script.arg(app.parent().context("the app is not in a folder")?);
        run(script)?;
        if installed_version()? < version {
            bail!("GitHub does not offer this version yet. Try again in a few minutes.");
        }
        Ok(())
    }

    pub fn restart(files: &[PathBuf]) -> Result<()> {
        let mut open = Command::new("/usr/bin/open");
        open.arg("-n").arg(running_app().context("the app is no longer there")?);
        if !files.is_empty() {
            open.arg("--args");
        }
        for file in files {
            open.arg(std::path::absolute(file)?);
        }
        run(open)
    }

    fn installed_version() -> Result<Version> {
        let app = running_app().context("the app is no longer there")?;
        let mut plutil = Command::new("/usr/bin/plutil");
        plutil.args(["-extract", "CFBundleShortVersionString", "raw"]).arg(app.join("Contents/Info.plist"));
        let answer = plutil.output()?;
        updates::parse(&String::from_utf8_lossy(&answer.stdout)).context("the new app has no version")
    }

    /// Waits for a command. If it fails, the error is what it said last.
    fn run(mut command: Command) -> Result<()> {
        // Into a file, because with a pipe the command would break off halfway
        // if the user quits the app meanwhile.
        let path = std::env::temp_dir().join(format!("rusticpdf-update-{}.txt", std::process::id()));
        let output = File::create(&path)?;
        command.stdin(Stdio::null()).stdout(output.try_clone()?).stderr(output);
        let status = command.status();
        let text = fs::read(&path).map(|t| String::from_utf8_lossy(&t).into_owned()).unwrap_or_default();
        let _ = fs::remove_file(&path);
        if !status.with_context(|| format!("{} cannot be started", command.get_program().display()))?.success() {
            bail!("{}", reason(&text));
        }
        Ok(())
    }

    fn reason(output: &str) -> &str {
        let lines = || output.lines().map(str::trim).filter(|l| !l.is_empty());
        let error = lines().rev().find_map(|l| l.strip_prefix("Error: "));
        error.or(lines().next_back()).unwrap_or("it ended without a reason")
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_reason_is_the_last_error() {
            assert_eq!(reason("==> Upgrading\nError: No such cask\nSee the help\n"), "No such cask");
            assert_eq!(reason("Downloading\n\nThe download failed.\n\n"), "The download failed.");
            assert_eq!(reason(""), "it ended without a reason");
        }

        #[test]
        fn a_command_that_fails_says_why() {
            let shell = |script: &str| {
                let mut sh = Command::new("/bin/sh");
                sh.args(["-c", script]);
                run(sh)
            };
            assert!(shell("echo fine").is_ok());
            assert_eq!(shell("echo first; echo broken >&2; exit 3").unwrap_err().to_string(), "broken");
        }

        #[test]
        fn nothing_is_replaced_while_developing() {
            assert_eq!(running_app(), None);
        }
    }
}
