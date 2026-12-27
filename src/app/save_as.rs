//! "Save as": the window that asks how small the pictures of the new file should be,
//! and packing them while the app can be used.

use super::{App, theme};
use crate::shrink::{Candidate, Packing, Quality, Smaller, candidates, on_all_cores};
use eframe::egui::{self, Align, Id, Key, Layout, Modifiers, Ui, vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// The window, while it is open.
pub(super) struct SaveWindow {
    pictures: Vec<Candidate>,
    /// How they are stored in the file that is open.
    now: Packing,
    quality: Quality,
    /// Where the slider is. It stays there while the original pictures are chosen.
    step: u8,
}

/// A file that is saved as soon as its pictures are packed.
pub(super) struct Saving {
    path: PathBuf,
    quality: Quality,
    total: usize,
    done: Arc<AtomicUsize>,
    packed: Receiver<Smaller>,
}

impl Saving {
    /// How many pictures are done, and how many there are.
    fn progress(&self) -> (usize, usize) {
        (self.done.load(Ordering::Relaxed), self.total)
    }
}

enum Choice {
    Cancel,
    Save,
}

impl App {
    /// Save the file in another place. If it has pictures that could be smaller, there
    /// is a question about them first.
    pub(super) fn ask_how_to_save(&mut self) {
        self.finish_edits();
        let Some(open) = &self.open else { return };
        if open.saving.is_some() {
            return self.notify("This file is being saved already");
        }
        let pictures = candidates(&open.pdf, &self.engine.std_widths);
        match Packing::of(&pictures) {
            Some(now) => {
                let quality = self.settings.picture_quality;
                // Taken away, or the Enter that chose this in a menu would also answer the question.
                self.ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                self.save_window = Some(SaveWindow { pictures, now, quality, step: 0 });
            }
            None => _ = self.save_as(),
        }
    }

    pub(super) fn show_save_window(&mut self) {
        // One question at a time.
        if self.confirm.is_some() || self.about.is_some() || self.password_window.is_some() {
            return;
        }
        let Some(window) = &mut self.save_window else { return };
        let modal = egui::Modal::new(egui::Id::unique("save-as")).frame(theme::dialog(&self.ctx));
        let modal = modal.show(&self.ctx, |ui| {
            ui.set_width(380.0);
            window.show(ui)
        });
        let choice = if modal.should_close() { Some(Choice::Cancel) } else { modal.inner };
        let Some(choice) = choice else { return };
        let Some(SaveWindow { pictures, quality, .. }) = self.save_window.take() else { return };
        if matches!(choice, Choice::Save) {
            self.settings.picture_quality = quality;
            self.settings.save();
            if let Some(path) = self.ask_for_place() {
                self.save_smaller(&path, quality, pictures);
            }
        }
    }

    /// Save with smaller pictures. That can take a while, so it goes on in the background.
    fn save_smaller(&mut self, path: &Path, quality: Quality, pictures: Vec<Candidate>) {
        let Some(open) = &mut self.open else { return };
        if quality == Quality::Original {
            open.pdf.set_quality(quality, Smaller::new());
            self.save_to(path);
            return;
        }
        let (send, packed) = channel();
        let done = Arc::new(AtomicUsize::new(0));
        let total = pictures.len();
        open.saving = Some(Saving { path: path.to_path_buf(), quality, total, done: done.clone(), packed });
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let count = || {
                done.fetch_add(1, Ordering::Relaxed);
                ctx.request_repaint();
            };
            // Nobody else has the counter any more if saving was canceled.
            let is_wanted = || Arc::strong_count(&done) > 1;
            let pack = |c: &Candidate| (c.id, (c.length(), is_wanted().then(|| c.smaller(quality)).flatten()));
            let _ = send.send(on_all_cores(&pictures, pack, count).into_iter().collect());
            ctx.request_repaint();
        });
    }

    /// Save the file in view once its pictures are packed.
    pub(super) fn update_saving(&mut self) {
        let is_changing = self.is_changing();
        let Some(open) = &mut self.open else { return };
        // Text that is being typed is not a part of the file yet.
        let Some(saving) = open.saving.take_if(|_| !is_changing) else { return };
        match saving.packed.try_recv() {
            Ok(pictures) => {
                open.pdf.set_quality(saving.quality, pictures);
                self.write_to(&saving.path);
            }
            Err(TryRecvError::Empty) => open.saving = Some(saving),
            Err(TryRecvError::Disconnected) => {
                self.error(anyhow::anyhow!("Saving was interrupted. The file was not saved"));
            }
        }
    }

    /// Whether some file is not saved completely yet.
    pub(super) fn is_saving(&self, mut tabs: impl Iterator<Item = usize>) -> bool {
        tabs.any(|tab| self.file(tab).is_some_and(|f| f.saving.is_some()))
    }

    /// How far it is, like [`recognition_bar`](Self::recognition_bar).
    pub(super) fn saving_bar(&mut self) {
        let Some(saving) = self.open.as_ref().and_then(|o| o.saving.as_ref()) else { return };
        let (done, total) = saving.progress();
        let is_packing = done < total;
        let text = if is_packing || !self.is_changing() {
            format!("Saving: picture {} of {total}", (done + 1).min(total))
        } else {
            "The file is saved when you finish editing".into()
        };
        // The two can be there at the same time.
        let above = if self.recognition.is_some() { 52.0 } else { 0.0 };
        if self.progress_bar("saving", &text, is_packing, above)
            && let Some(open) = &mut self.open
        {
            open.saving = None;
        }
    }
}

impl SaveWindow {
    fn show(&mut self, ui: &mut Ui) -> Option<Choice> {
        ui.heading("Save as");
        let about = ui.weak("Smaller pictures and scans make the file smaller. Text and drawings always stay sharp.");
        ui.add_space(10.0);
        self.show_choices(ui, about.id);
        ui.add_space(6.0);
        ui.label(explained(self.quality, &self.now));
        ui.weak(stored(&self.now));
        if self.quality != Quality::Original && self.now.is_within(self.quality) {
            ui.weak("They are that small already, so hardly anything changes.");
        }
        ui.add_space(14.0);
        let mut choice = None;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let is_entered = ui.input(|i| i.key_pressed(Key::Enter));
                if theme::primary(ui, "Choose place…").clicked() || is_entered {
                    choice = Some(Choice::Save);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(Choice::Cancel);
                }
            });
        });
        choice
    }

    /// The original pictures are apart from the smaller ones: they are not the first step
    /// of the slider, but leave everything as it is.
    fn show_choices(&mut self, ui: &mut Ui, label: Id) {
        const GAP: f32 = 12.0;
        let spacing = ui.spacing().item_spacing.x;
        let count = Quality::NAMED.len() as f32 + 1.0;
        let size = vec2((ui.available_width() - GAP) / count, theme::HEIGHT);
        ui.horizontal_top(|ui| {
            let chosen = (self.quality == Quality::Original).then_some(0);
            if ui.allocate_ui(size, |ui| theme::segments(ui, &["Original"], chosen)).inner.is_some() {
                self.quality = Quality::Original;
            }
            ui.add_space(GAP - spacing);
            ui.vertical(|ui| {
                let chosen = Quality::NAMED.iter().position(|(q, _)| *q == self.quality);
                if let Some(i) = theme::segments(ui, &Quality::NAMED.map(|(_, name)| name), chosen) {
                    self.quality = Quality::NAMED[i].0;
                }
                match self.quality {
                    Quality::Smaller(step) => self.step = step,
                    Quality::Original => ui.multiply_opacity(0.4),
                }
                let slider = theme::slider_below(ui, Quality::NAMED.len() as u8, Quality::STEPS, &mut self.step);
                let slider = slider.labelled_by(label);
                // A click where the handle is already chooses that, too.
                if slider.changed() || slider.is_pointer_button_down_on() {
                    self.quality = Quality::Smaller(self.step);
                }
            });
        });
    }
}

/// What happens to the pictures.
fn explained(quality: Quality, now: &Packing) -> String {
    let Some((sharpness, percent)) = quality.limits() else {
        return "Pictures stay exactly as they are in the open file.".into();
    };
    // Photos never get a higher quality than they have.
    let percent = now.quality.map_or(percent, |own| percent.min(own));
    let used = match sharpness {
        200.0.. => "Good for printing",
        130.0.. => "Good for reading on a screen",
        _ => "For sending, with visible losses",
    };
    format!("{used}: at most {sharpness:.0} dpi, quality {percent} %.")
}

/// How the pictures are in the open file.
fn stored(now: &Packing) -> String {
    let sharpness = now.sharpness.round();
    match now.quality {
        Some(quality) => format!("In the open file: about {sharpness} dpi, quality {quality} %."),
        None => format!("In the open file: about {sharpness} dpi, stored without loss."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_tells_how_pictures_are_stored() {
        let photo = Packing { sharpness: 199.6, quality: Some(75) };
        assert_eq!(stored(&photo), "In the open file: about 200 dpi, quality 75 %.");
        assert!(!photo.is_within(Quality::MEDIUM) && photo.is_within(Quality::HIGHEST));
        assert_eq!(explained(Quality::HIGHEST, &photo), "Good for printing: at most 220 dpi, quality 75 %.");
        assert_eq!(explained(Quality::MEDIUM, &photo), "Good for reading on a screen: at most 150 dpi, quality 70 %.");
        let exact = Packing { sharpness: 96.0, quality: None };
        assert_eq!(stored(&exact), "In the open file: about 96 dpi, stored without loss.");
        assert!(!exact.is_within(Quality::HIGHEST));
        assert_eq!(explained(Quality::HIGHEST, &exact), "Good for printing: at most 220 dpi, quality 85 %.");
    }
}
