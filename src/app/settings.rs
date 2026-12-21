//! What the app remembers between starts.

use std::path::PathBuf;

pub struct Settings {
    /// Where to save; `None` keeps the settings in memory only.
    path: Option<PathBuf>,
    pub panel_open: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { path: None, panel_open: true }
    }
}

const PANEL_CLOSED: &str = "panel=closed";

impl Settings {
    /// The settings of the current user.
    pub fn load() -> Self {
        folder().map_or_else(Self::default, |f| Self::load_from(f.join("settings.txt")))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        Self { path: Some(path), panel_open: !text.lines().any(|l| l.trim() == PANEL_CLOSED) }
    }

    /// Not being able to save is no reason to interrupt the user: the choice
    /// then only lasts until the app is closed.
    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let panel = if self.panel_open { "panel=open" } else { PANEL_CLOSED };
        let _ = std::fs::write(path, format!("{panel}\n"));
    }
}

fn folder() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else if cfg!(windows) {
        var("APPDATA")?
    } else {
        var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))?
    };
    Some(base.join("PDF Editor"))
}
