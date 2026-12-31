//! Installs a newer version with one click, on a Mac and on Windows. A download
//! in the browser would be blocked by macOS, because the app is not signed by
//! Apple, and Windows would warn about it.
//!
//! It uses what the app was installed with: on a Mac Homebrew or
//! `install-macos.sh`, on Windows the installer of the new version.

use super::updates::Version;
use anyhow::Result;
use std::path::PathBuf;

/// How the running app can be replaced. Tests use their own.
#[derive(Clone, Copy)]
pub struct Installer {
    /// Puts this version, or a newer one, in the place of the running app. On
    /// Windows, where a running app cannot be replaced, it only gets it ready.
    pub install: fn(Version) -> Result<()>,
    /// Starts the new version with these files. The running one has to close: on
    /// Windows, the installer waits for that.
    pub restart: fn(&[PathBuf]) -> Result<()>,
    /// Does the same in the terminal, if it does not work from here.
    pub command: &'static str,
}

impl Installer {
    /// `None` if the user has to download new versions in the browser.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn find() -> Option<Self> {
        None
    }

    #[cfg(windows)]
    pub fn find() -> Option<Self> {
        let command =
            "powershell -c \"irm https://github.com/cyber655/rusticpdf/raw/main/install-windows.ps1 | iex\"";
        let installer = Self { install: windows::download, restart: windows::install_and_restart, command };
        windows::is_installed().then_some(installer)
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
#[cfg(windows)]
pub use windows::remove_downloads;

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

#[cfg(windows)]
mod windows {
    use super::Version;
    use crate::app::updates;
    use anyhow::{Context as _, Result};
    use std::env;
    use std::ffi::OsString;
    use std::fs::{self, File, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::OnceLock;

    const SETUP: &str = "RusticPDF-setup.exe";
    /// The folders with a downloaded installer are called this and a number.
    const FOLDER: &str = "rusticpdf-setup-";

    /// The downloaded installer. It stays open until the app closes, so that
    /// nobody can change it, and other windows of the app cannot remove it.
    static DOWNLOADED: OnceLock<File> = OnceLock::new();

    /// Not the version from the .zip: the installer would not replace it, but
    /// add another one.
    pub fn is_installed() -> bool {
        env::current_exe().is_ok_and(|app| app.with_file_name("unins000.exe").is_file())
    }

    /// Each window of the app is a process with a folder of its own.
    fn folder() -> PathBuf {
        env::temp_dir().join(format!("{FOLDER}{}", std::process::id()))
    }

    pub fn download(version: Version) -> Result<()> {
        const FILE_SHARE_READ: u32 = 1;
        let folder = folder();
        // From an earlier try.
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).context("there is no place for the download")?;
        let version = updates::text(version);
        let processor = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        let mut curl = updates::curl();
        // Gives up if nothing arrives for a minute.
        curl.args(["--location", "--connect-timeout", "10", "--speed-time", "60"]);
        // Only the name, because curl does not understand every letter in a path.
        curl.current_dir(&folder).args(["--output", SETUP]);
        let releases = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/download");
        curl.arg(format!("{releases}/v{version}/RusticPDF-{version}-windows-{processor}-setup.exe"));
        updates::answer(curl)?;
        let setup = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(folder.join(SETUP));
        // There is no other one: after a success, nothing is downloaded again.
        let _ = DOWNLOADED.set(setup.context("the download cannot be opened")?);
        Ok(())
    }

    pub fn install_and_restart(files: &[PathBuf]) -> Result<()> {
        let mut setup = Command::new(folder().join(SETUP));
        // Without the last one, it would close other windows of the app together
        // with their unsaved changes.
        setup.args(["/SILENT", "/NORESTART", "/NOCANCEL", "/NOCLOSEAPPLICATIONS"]);
        // Both are only known to this installer, see [Code] in bundle-windows.iss.
        setup.arg(option("/UPDATE=", &[env::current_exe()?])?);
        setup.arg(option("/OPEN=", files)?);
        setup.spawn().context("the installer cannot be started")?;
        Ok(())
    }

    /// An option with several paths. Between them is a "|", which none can contain.
    fn option(name: &str, paths: &[PathBuf]) -> Result<OsString> {
        let mut option = OsString::from(name);
        for (i, path) in paths.iter().enumerate() {
            if i > 0 {
                option.push("|");
            }
            option.push(std::path::absolute(path)?);
        }
        Ok(option)
    }

    /// Removes the installers of earlier updates. Windows does not allow it for
    /// those that are still needed.
    pub fn remove_downloads() {
        for folder in fs::read_dir(env::temp_dir()).into_iter().flatten().flatten() {
            if folder.file_name().to_str().is_some_and(|name| name.starts_with(FOLDER)) {
                let _ = fs::remove_dir_all(folder.path());
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_installer_gets_all_files_in_one_option() {
            let files = [PathBuf::from(r"C:\My files\a.pdf"), PathBuf::from(r"D:\b.pdf")];
            assert_eq!(option("/OPEN=", &files).unwrap(), r"/OPEN=C:\My files\a.pdf|D:\b.pdf");
            assert_eq!(option("/OPEN=", &[]).unwrap(), "/OPEN=");
        }

        #[test]
        fn nothing_is_replaced_while_developing() {
            assert!(!is_installed());
        }
    }
}
