//! Highlighting text and striking it through.

use super::canvas::Ending;
use super::handwriting::dot;
use super::{App, Selected};
use crate::edit::{self, Mark};
use crate::geom::Quad;
use crate::scene::{Rgb, Scene, Selection};
use eframe::egui::{Color32, Ui};
use lopdf::ObjectId;
use std::rc::Rc;

const COLORS: [(&str, [u8; 3]); 4] = [
    ("Highlight in yellow", [255, 235, 80]),
    ("Highlight in green", [170, 240, 150]),
    ("Highlight in blue", [160, 215, 255]),
    ("Highlight in pink", [255, 185, 215]),
];

/// The outlines of selected text, one for each line.
fn outlines(scene: &Scene, sel: &Selection) -> Vec<Quad> {
    let parts = if sel.is_text() { scene.parts(sel) } else { vec![] };
    parts.into_iter().map(|(line, units)| scene.quad(&Selection::Text { line, units })).collect()
}

impl App {
    /// The buttons to mark the selected or edited text.
    pub(super) fn mark_buttons(&mut self, ui: &mut Ui, color: Rgb) {
        let is_struck = self.has_mark(Mark::Strike);
        let mut chosen = None;
        let mut removed = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (name, rgb) in COLORS {
                let [r, g, b] = rgb;
                if dot(ui, 7.5, Color32::from_rgb(r, g, b), false, name) {
                    chosen = Some((Mark::Highlight, rgb.map(|v| v as f32 / 255.0)));
                }
            }
            ui.add_space(6.0);
            if is_struck {
                if ui.button("Remove strike").clicked() {
                    removed = Some(Mark::Strike);
                }
            } else if ui.button("Strike through").clicked() {
                chosen = Some((Mark::Strike, color));
            }
        });
        if let Some((mark, color)) = chosen {
            self.mark_text(mark, color);
        }
        if self.has_mark(Mark::Highlight) {
            ui.add_space(2.0);
            if ui.button("Remove highlight").clicked() {
                removed = Some(Mark::Highlight);
            }
        }
        if let Some(mark) = removed {
            self.remove_marks(mark);
        }
    }

    /// Where the text is that is to be marked, after finishing the edits.
    fn text_to_mark(&mut self) -> Option<(ObjectId, Vec<Quad>)> {
        if self.editor.is_some() {
            if !self.write_typed() {
                return None;
            }
            let marked = self.editor.as_ref()?.marked_quads();
            self.finish_text_editor(Ending::Keep);
            return Some(marked);
        }
        self.finish_adjust();
        let Selected { page, sel } = self.selected.clone()?;
        Some((page, outlines(&*self.scene(page)?, &sel)))
    }

    fn mark_text(&mut self, mark: Mark, color: Rgb) {
        let Some((page, quads)) = self.text_to_mark().filter(|(_, quads)| !quads.is_empty()) else { return };
        let Some(scene) = self.scene(page) else { return };
        let Some(open) = &mut self.open else { return };
        if let Err(e) = edit::mark_text(&mut open.pdf, &scene, &quads, mark, color) {
            open.pdf.rollback();
            self.error(e);
            return;
        }
        let label = if mark == Mark::Highlight { "Highlight text" } else { "Strike through" };
        let about = self.selected.as_ref().map(|s| super::history::subject(&scene, &s.sel)).unwrap_or_default();
        open.pdf.commit_about(label, about);
    }

    /// Whether the selected text has such a mark. While typing, only new ones are made.
    fn has_mark(&mut self, mark: Mark) -> bool {
        self.editor.is_none()
            && self.selected_outlines().is_some_and(|(scene, quads)| !edit::marks_on(&scene, &quads, mark).is_empty())
    }

    fn selected_outlines(&mut self) -> Option<(Rc<Scene>, Vec<Quad>)> {
        let sel = self.selected.clone()?.sel;
        // From before a change that is not finished: the selection belongs to that.
        let scene = self.selection_scene()?;
        let quads = outlines(&scene, &sel);
        Some((scene, quads))
    }

    fn remove_marks(&mut self, mark: Mark) {
        self.finish_adjust();
        let Some((scene, quads)) = self.selected_outlines() else { return };
        let marks = edit::marks_on(&scene, &quads, mark);
        let Some(open) = self.open.as_mut().filter(|_| !marks.is_empty()) else { return };
        if let Err(e) = edit::delete(&mut open.pdf, &scene, &Selection::Drawing(marks)) {
            open.pdf.rollback();
            self.error(e);
            return;
        }
        open.pdf.commit(if mark == Mark::Highlight { "Remove highlight" } else { "Remove strike" });
    }
}
