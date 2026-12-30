//! What the app remembers between starts.

use super::window::WindowPlace;
use crate::scene::Granularity;
use crate::shrink::Quality;
use std::ops::RangeInclusive;
use std::path::PathBuf;

pub struct Settings {
    /// Where to save; `None` keeps the settings in memory only.
    path: Option<PathBuf>,
    pub panel_open: bool,
    /// Whether the panel unfolds for the places that a search has found.
    pub search_opens_panel: bool,
    /// How much text a click selects.
    pub granularity: Granularity,
    /// Text below makes way for text that gets longer.
    pub make_room: bool,
    /// Whether pages are only read, so that a click changes nothing.
    pub read_mode: bool,
    pub look_for_updates: bool,
    /// Whether the start page has a list of the files opened last, see `recent`.
    pub show_recent: bool,
    /// The day of the last search for updates, like "2026-12-31".
    pub updates_checked: String,
    /// The day the app last offered to open all PDFs, or "never" to stop that.
    pub default_app_asked: String,
    /// How small the pictures were when somebody last used "Save as".
    pub picture_quality: Quality,
    /// Whether unclear words of scans are read once more, by a slower model.
    pub reads_twice: bool,
    /// A word is unclear if the app is more uncertain of one of its letters, in percent.
    pub uncertainty: u8,
    /// Where the window was last.
    pub window: Option<WindowPlace>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            path: None,
            panel_open: true,
            search_opens_panel: true,
            granularity: Granularity::Paragraph,
            make_room: true,
            read_mode: false,
            look_for_updates: true,
            show_recent: true,
            updates_checked: String::new(),
            default_app_asked: String::new(),
            picture_quality: Quality::Original,
            reads_twice: true,
            uncertainty: USUAL_UNCERTAINTY,
            window: None,
        }
    }
}

/// What can be chosen for [`Settings::uncertainty`], and what it is at first.
pub const UNCERTAINTY_RANGE: RangeInclusive<u8> = 0..=90;
pub const USUAL_UNCERTAINTY: u8 = 20;

const PANEL_CLOSED: &str = "panel=closed";
const NO_SEARCH_PANEL: &str = "search_panel=stays";
const NO_ROOM: &str = "text_below=stays";
const READ_MODE: &str = "mode=read";
const NO_UPDATES: &str = "updates=off";
const NO_RECENT: &str = "recent_files=off";
const READ_ONCE: &str = "unclear_text=read_once";
const UNCERTAINTY: &str = "uncertainty=";
const UPDATES_CHECKED: &str = "updates_checked=";
const DEFAULT_APP_ASKED: &str = "default_app_asked=";
const WINDOW: &str = "window=";
const GRANULARITY: [(Granularity, &str); 4] = [
    (Granularity::Paragraph, "select=paragraph"),
    (Granularity::Line, "select=line"),
    (Granularity::Word, "select=word"),
    (Granularity::Letter, "select=letter"),
];
const QUALITY: [(Quality, &str); 4] = [
    (Quality::Original, "pictures=original"),
    (Quality::HIGHEST, "pictures=high"),
    (Quality::MEDIUM, "pictures=medium"),
    (Quality::SMALL, "pictures=small"),
];
/// Before the step of a quality without a name.
const QUALITY_STEP: &str = "pictures=";

impl Settings {
    /// The settings of the current user.
    pub fn load() -> Self {
        folder().map_or_else(Self::default, |f| Self::load_from(f.join("settings.txt")))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let has = |setting: &str| text.lines().any(|l| l.trim() == setting);
        let value = |name: &str| text.lines().find_map(|l| l.trim().strip_prefix(name));
        let chosen = GRANULARITY.iter().find(|(_, name)| has(name));
        let quality = QUALITY.iter().find(|(_, name)| has(name)).map(|(q, _)| *q);
        let step = || value(QUALITY_STEP)?.parse::<u8>().ok();
        let uncertainty = value(UNCERTAINTY).and_then(|v| v.parse().ok()).unwrap_or(USUAL_UNCERTAINTY);
        Self {
            path: Some(path),
            panel_open: !has(PANEL_CLOSED),
            search_opens_panel: !has(NO_SEARCH_PANEL),
            granularity: chosen.map_or(Granularity::Paragraph, |(g, _)| *g),
            picture_quality: quality.or_else(|| step().map(Quality::Smaller)).unwrap_or_default(),
            make_room: !has(NO_ROOM),
            read_mode: has(READ_MODE),
            look_for_updates: !has(NO_UPDATES),
            show_recent: !has(NO_RECENT),
            reads_twice: !has(READ_ONCE),
            uncertainty: uncertainty.min(*UNCERTAINTY_RANGE.end()),
            updates_checked: value(UPDATES_CHECKED).unwrap_or_default().into(),
            default_app_asked: value(DEFAULT_APP_ASKED).unwrap_or_default().into(),
            window: value(WINDOW).and_then(WindowPlace::from_text),
        }
    }

    /// Where another file belongs that the app keeps next to the settings.
    pub(super) fn path_beside(&self, name: &str) -> Option<PathBuf> {
        self.path.as_ref().map(|p| p.with_file_name(name))
    }

    /// Not being able to save is no reason to interrupt the user: the choice
    /// then only lasts until the app is closed.
    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let panel = if self.panel_open { "panel=open" } else { PANEL_CLOSED };
        let search = if self.search_opens_panel { "search_panel=opens" } else { NO_SEARCH_PANEL };
        let room = if self.make_room { "text_below=moves" } else { NO_ROOM };
        let mode = if self.read_mode { READ_MODE } else { "mode=edit" };
        let named = QUALITY.iter().find(|(q, _)| *q == self.picture_quality);
        let pictures = match self.picture_quality {
            Quality::Smaller(step) if named.is_none() => format!("{QUALITY_STEP}{step}"),
            _ => named.map_or("", |(_, name)| name).into(),
        };
        let select = GRANULARITY.iter().find(|(g, _)| *g == self.granularity).map_or("", |(_, name)| name);
        let updates = if self.look_for_updates { "updates=daily" } else { NO_UPDATES };
        let recent = if self.show_recent { "recent_files=on" } else { NO_RECENT };
        let unclear = if self.reads_twice { "unclear_text=read_twice" } else { READ_ONCE };
        let scans = format!("{unclear}\n{UNCERTAINTY}{}", self.uncertainty);
        let (checked, asked) = (&self.updates_checked, &self.default_app_asked);
        let days = format!("{UPDATES_CHECKED}{checked}\n{DEFAULT_APP_ASKED}{asked}");
        let window = self.window.map(|w| format!("{WINDOW}{}\n", w.to_text())).unwrap_or_default();
        let text = format!("{panel}\n{search}\n{select}\n{pictures}\n{room}\n{mode}\n{updates}\n{recent}\n{scans}\n{days}\n{window}");
        let _ = std::fs::write(path, text);
    }

    /// Saves nothing but the place of the window: this happens whenever the app
    /// is closed, and another window may have changed the rest since.
    pub fn save_window(&self) {
        let Some(path) = &self.path else { return };
        let mut stored = Self::load_from(path.clone());
        if stored.window != self.window {
            stored.window = self.window;
            stored.save();
        }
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
    Some(base.join("RusticPDF"))
}
