//! What the app remembers between starts.

use crate::scene::Granularity;
use std::path::PathBuf;

pub struct Settings {
    /// Where to save; `None` keeps the settings in memory only.
    path: Option<PathBuf>,
    pub panel_open: bool,
    /// How much text a click selects.
    pub granularity: Granularity,
    /// Text below makes way for text that gets longer.
    pub make_room: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { path: None, panel_open: true, granularity: Granularity::Paragraph, make_room: true }
    }
}

const PANEL_CLOSED: &str = "panel=closed";
const NO_ROOM: &str = "text_below=stays";
const GRANULARITY: [(Granularity, &str); 4] = [
    (Granularity::Paragraph, "select=paragraph"),
    (Granularity::Line, "select=line"),
    (Granularity::Word, "select=word"),
    (Granularity::Letter, "select=letter"),
];

impl Settings {
    /// The settings of the current user.
    pub fn load() -> Self {
        folder().map_or_else(Self::default, |f| Self::load_from(f.join("settings.txt")))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let has = |setting: &str| text.lines().any(|l| l.trim() == setting);
        let chosen = GRANULARITY.iter().find(|(_, name)| has(name));
        Self {
            path: Some(path),
            panel_open: !has(PANEL_CLOSED),
            granularity: chosen.map_or(Granularity::Paragraph, |(g, _)| *g),
            make_room: !has(NO_ROOM),
        }
    }

    /// Not being able to save is no reason to interrupt the user: the choice
    /// then only lasts until the app is closed.
    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let panel = if self.panel_open { "panel=open" } else { PANEL_CLOSED };
        let room = if self.make_room { "text_below=moves" } else { NO_ROOM };
        let select = GRANULARITY.iter().find(|(g, _)| *g == self.granularity).map_or("", |(_, name)| name);
        let _ = std::fs::write(path, format!("{panel}\n{select}\n{room}\n"));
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
