//! The files opened last, as a short list on the start page and in the menu
//! "File". Those that are gone stay in it, but gray: a drive may only be unplugged.

use super::App;
use super::commands::RecentFile;
use super::theme::{self, icons};
use eframe::egui::{Align, Layout, Ui, vec2};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

/// How many files are remembered.
const MOST: usize = 6;
const WIDTH: f32 = 340.0;
const GAP: f32 = 2.0;
/// The height of the title, and of each file.
const ROW: f32 = theme::HEIGHT + GAP;
/// Above and below the list.
const SPACE: f32 = 26.0;
/// Seconds until the app looks again which files are gone.
const PAUSE: f64 = 2.0;

pub(super) struct RecentFiles {
    /// Where to save; `None` keeps the list in memory only.
    path: Option<PathBuf>,
    /// The last one first.
    files: Vec<PathBuf>,
    /// Those that were gone at the last look.
    missing: Vec<PathBuf>,
    /// The current look, in the background: a network drive may take a while.
    look: Option<Receiver<Vec<PathBuf>>>,
    next_look: f64,
}

impl RecentFiles {
    pub(super) fn load(path: Option<PathBuf>) -> Self {
        let mut list = Self { path, files: vec![], missing: vec![], look: None, next_look: 0.0 };
        list.read();
        list
    }

    /// Whether nothing is going on in the background.
    pub(super) fn is_idle(&self) -> bool {
        self.look.is_none()
    }

    fn read(&mut self) {
        if let Some(text) = self.path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
            self.files = text.lines().filter(|l| !l.is_empty()).map(PathBuf::from).take(MOST).collect();
        }
    }

    fn add(&mut self, file: PathBuf) {
        // Another window may have added some.
        self.read();
        if self.files.first() == Some(&file) {
            return;
        }
        self.files.retain(|f| *f != file);
        self.files.insert(0, file);
        self.files.truncate(MOST);
        self.save();
    }

    /// The file stays, but empty: other windows then forget theirs, too.
    pub(super) fn clear(&mut self) {
        self.files.clear();
        self.save();
    }

    /// Like the settings: not being able to save is no reason to interrupt the user.
    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        // Every file has its own line.
        let files = self.files.iter().filter_map(|f| f.to_str()).filter(|f| !f.contains(['\n', '\r']));
        let _ = std::fs::write(path, files.collect::<Vec<_>>().join("\n"));
    }
}

impl App {
    /// Puts a file that was just opened or saved at the top of the list.
    pub(super) fn remember_file(&mut self, file: &Path) {
        if !self.settings.show_recent {
            return;
        }
        // The app may be started in another folder next time.
        if let Ok(file) = std::path::absolute(file) {
            self.recent.add(file);
        }
    }

    /// The list as it is shown.
    pub(super) fn recent_entries(&self) -> Vec<RecentFile> {
        if !self.settings.show_recent {
            return vec![];
        }
        let entry = |file: &PathBuf| RecentFile {
            name: file.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            place: file.display().to_string(),
            is_missing: self.recent.missing.contains(file),
        };
        self.recent.files.iter().map(entry).collect()
    }

    pub(super) fn open_recent(&mut self, index: usize) {
        if let Some(file) = self.recent.files.get(index).cloned() {
            self.open_path(&file);
        }
    }

    /// Finds out which files are gone, again and again.
    pub(super) fn update_recent_files(&mut self) {
        let now = self.ctx.input(|i| i.time);
        if let Some(look) = &self.recent.look {
            match look.try_recv() {
                Ok(missing) => self.recent.missing = missing,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {}
            }
            self.recent.look = None;
            // Counted from the end, or a slow drive would keep the app busy all the time.
            self.recent.next_look = now + PAUSE;
        }
        if self.settings.show_recent && !self.recent.files.is_empty() && now >= self.recent.next_look {
            let mut files = self.recent.files.clone();
            self.recent.look = Some(self.in_background(move || {
                // A file that cannot be reached for another reason may still be there.
                files.retain(|f| matches!(f.try_exists(), Ok(false)));
                files
            }));
        }
    }

    /// How many of the files fit into this height, and how much of it they take.
    pub(super) fn recent_files_in(&self, height: f32) -> (usize, f32) {
        let files = if self.settings.show_recent { self.recent.files.len() } else { 0 };
        let fitting = ((height - SPACE) / ROW - 1.0).max(0.0) as usize;
        match files.min(fitting) {
            0 => (0, 0.0),
            count => (count, SPACE + (count + 1) as f32 * ROW),
        }
    }

    pub(super) fn recent_files(&mut self, ui: &mut Ui, count: usize) {
        if count == 0 {
            return;
        }
        let mut chosen = None;
        ui.add_space(SPACE - ui.spacing().item_spacing.y);
        let size = vec2(WIDTH, (count + 1) as f32 * ROW);
        ui.allocate_ui_with_layout(size, Layout::top_down_justified(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = GAP;
            ui.horizontal(|ui| {
                // As far to the right as the icons below.
                ui.add_space(ui.spacing().button_padding.x);
                ui.weak("Recently opened");
            });
            for (i, file) in self.recent_entries().into_iter().take(count).enumerate() {
                let button = theme::quiet((theme::icon(icons::ADD_PDF), file.name)).truncate();
                let r = ui.add_enabled(!file.is_missing, button);
                let r = r.on_disabled_hover_text(format!("No longer there: {}", file.place)).on_hover_text(file.place);
                if r.clicked() {
                    chosen = Some(i);
                }
            }
        });
        if let Some(index) = chosen {
            self.open_recent(index);
        }
    }
}
