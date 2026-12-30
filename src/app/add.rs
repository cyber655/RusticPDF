//! The "Add" menu: new text, pictures, handwriting, shapes and links.

use super::canvas::{Added, PlacedPage, screen_to_view};
use super::draw::Tool;
use super::theme::{self, Sketch, icons};
use super::{ACCENT, App, Selected};
use crate::edit::{self, NewText};
use crate::picture::{ENDINGS, NewPicture};
use crate::scene::{Scene, Selection};
use anyhow::Context as _;
use eframe::egui::{self, CursorIcon, Pos2, Rect, Stroke, Ui, vec2};
use lopdf::ObjectId;
use std::path::Path;

/// PDF points per pixel, the usual size of pictures on screen.
const POINTS_PER_PIXEL: f64 = 0.75;
/// The largest part of a page that a new picture covers.
const MAX_PART: f64 = 0.6;
/// Height of the middle of the letters above the baseline, in parts of the size.
const MIDDLE: f64 = 0.35;

impl App {
    pub(super) fn add_button(&mut self, ui: &mut Ui, with_name: bool) {
        let button = if with_name {
            ui.add(theme::quiet((theme::icon(icons::PLUS), "Add")))
        } else {
            theme::icon_button(ui, true, icons::PLUS, "Add")
        };
        let button = button.on_hover_text("Add text, a picture, handwriting, a shape or a link to the page");
        theme::menu(&button).show(|ui| {
            if ui.button((theme::icon(icons::TEXT), "Text")).clicked() {
                self.finish_edits();
                self.selected = None;
                self.placing_text = true;
                self.notify("Click where the text should start. Esc cancels.");
            }
            if ui.button((theme::icon(icons::PICTURE), "Picture…")).clicked() {
                let dialog = rfd::FileDialog::new().add_filter("Pictures", &ENDINGS);
                if let Some(path) = dialog.pick_file() {
                    self.add_picture(&path);
                }
            }
            if ui.button((theme::scribble(), "Handwriting")).clicked() {
                self.start_handwriting();
            }
            for (tool, symbol, name) in [
                (Tool::Line, Sketch::Line, "Line"),
                (Tool::Arrow, Sketch::Arrow, "Arrow"),
                (Tool::Frame, Sketch::Frame, "Box"),
            ] {
                if ui.button((theme::sketch(symbol), name)).clicked() {
                    self.start_drawing(tool);
                }
            }
            let link = ui.button((theme::sketch(Sketch::Link), "Link…"));
            if link.on_hover_text("For the selected text or picture, or else for an area you draw").clicked() {
                self.start_link();
            }
            ui.separator();
            let black_out = ui.button((theme::sketch(Sketch::BlackOut), "Black out"));
            if black_out.on_hover_text("Removes a part of the page from the file for good").clicked() {
                self.start_drawing(Tool::BlackOut);
            }
        });
    }

    /// Put a picture file into the middle of what is visible of the page.
    pub fn add_picture(&mut self, path: &Path) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let read = std::fs::read(path).map_err(anyhow::Error::from).and_then(NewPicture::read);
        let read = read.with_context(|| format!("Could not add “{name}”"));
        self.place_picture(read, name, None, None);
    }

    /// Put a picture on the page, with its middle at a screen position or else
    /// in the middle of what is visible of the current page. Without a size in
    /// points, that depends on its pixels.
    pub(super) fn place_picture(
        &mut self,
        picture: anyhow::Result<NewPicture>,
        name: String,
        at: Option<(Pos2, PlacedPage)>,
        size: Option<(f64, f64)>,
    ) {
        self.finish_edits();
        self.placing_text = false;
        if let Err(e) = picture.and_then(|p| self.try_place_picture(p, name, at, size)) {
            if let Some(open) = &mut self.open {
                open.pdf.rollback();
            }
            self.error(e);
        }
    }

    fn try_place_picture(
        &mut self,
        picture: NewPicture,
        name: String,
        at: Option<(Pos2, PlacedPage)>,
        size: Option<(f64, f64)>,
    ) -> anyhow::Result<()> {
        let at = at.or_else(|| self.middle_of_view());
        let current = self.open.as_ref().and_then(|o| o.pdf.pages().get(self.current_index()).copied());
        let Some(page) = at.map(|(_, page)| page.id).or(current) else { return Ok(()) };
        let Some(scene) = self.scene(page) else { return Ok(()) };

        let (width, height) = scene.page_box.size();
        let part = if size.is_some() { 1.0 } else { MAX_PART };
        let points = |pixels: u32| pixels.max(1) as f64 * POINTS_PER_PIXEL;
        let natural = size.unwrap_or_else(|| (points(picture.width), points(picture.height)));
        let k = (width * part / natural.0).min(height * part / natural.1).min(1.0);
        let size = (natural.0 * k, natural.1 * k);
        let middle = at.map(|(pos, page)| screen_to_view(page.rect, self.canvas.zoom, pos));
        let middle = middle.unwrap_or((width / 2.0, height / 2.0));
        let at = (
            (middle.0 - size.0 / 2.0).clamp(0.0, (width - size.0).max(0.0)),
            (middle.1 - size.1 / 2.0).clamp(0.0, (height - size.1).max(0.0)),
        );
        let Some(open) = &mut self.open else { return Ok(()) };
        edit::add_picture(&mut open.pdf, &scene, picture, at, size)?;
        open.pdf.commit_about("Add picture", name);
        let count = self.scene(page).map_or(0, |s| s.pictures.len());
        self.selected = count.checked_sub(1).map(|i| Selected { page, sel: Selection::Picture(i) });
        Ok(())
    }

    /// The next click on a page decides where new text goes.
    pub(super) fn place_text(&mut self, ui: &Ui, bg: &egui::Response, on_page: Option<PlacedPage>) {
        let pointer = bg.hover_pos().or(bg.interact_pointer_pos());
        let (Some(pos), Some(PlacedPage { id: page, rect })) = (pointer, on_page) else { return };
        let Some(scene) = self.scene(page) else { return };
        let zoom = self.canvas.zoom;
        let mut text = new_text(&scene, self.scene_before(page).as_deref(), rect, zoom, pos);
        // Alt puts it exactly where the pointer is.
        if !ui.input(|i| i.modifiers.alt)
            && let Some(model) = self.model_for(page)
        {
            model.align_new(&mut text, zoom).paint(ui, PlacedPage { id: page, rect }, zoom);
        }
        ui.ctx().set_cursor_icon(CursorIcon::Text);
        let size = text.size as f32;
        let middle = rect.min + vec2(text.at.0 as f32, text.at.1 as f32 - MIDDLE as f32 * size) * zoom;
        let half = vec2(0.0, size * zoom * 0.55);
        ui.painter().line_segment([middle - half, middle + half], Stroke::new(2.0, ACCENT));
        if ui.input(|i| i.pointer.primary_pressed()) && bg.is_pointer_button_down_on() {
            self.placing_text = false;
            self.message = None;
            self.type_new_text(page, text);
        }
    }

    /// Start new text at a screen position on a page.
    pub(super) fn type_new_text_at(&mut self, pos: Pos2, PlacedPage { id: page, rect }: PlacedPage) {
        if let Some(scene) = self.scene(page) {
            let before = self.scene_before(page);
            self.type_new_text(page, new_text(&scene, before.as_deref(), rect, self.canvas.zoom, pos));
        }
    }

    /// Put the text on the page and start typing in it. It only stays if
    /// something is typed.
    fn type_new_text(&mut self, page: ObjectId, mut text: NewText) {
        let Some(before) = self.scene(page) else { return };
        let start = text.at.1;
        // Right next to other text it would become a part of that line.
        for nudge in [0.0, 0.35, -0.35, 0.7, -0.7] {
            text.at.1 = start + nudge * text.size;
            let Some(open) = &mut self.open else { return };
            open.pdf.rollback();
            if let Err(e) = edit::add_text(&mut open.pdf, &before, &text) {
                open.pdf.rollback();
                self.error(e);
                return;
            }
            let Some(scene) = self.scene(page) else { return };
            let run = scene.runs.len() - 1;
            let Some(line) = scene.lines.iter().position(|l| l.runs == [run]) else { continue };
            let units = 0..scene.lines[line].units.len();
            self.selected = Some(Selected { page, sel: Selection::Text { line, units } });
            self.start_typing(None, Some((before, Added::New(text))));
            return;
        }
        if let Some(open) = &mut self.open {
            open.pdf.rollback();
        }
        self.notify("There is no room for new text here");
    }
}

/// Text for a screen position on a page that is drawn at `rect`. On a page
/// without text it looks like the end of the page before.
fn new_text(scene: &Scene, before: Option<&Scene>, rect: Rect, zoom: f32, pos: Pos2) -> NewText {
    let at = screen_to_view(rect, zoom, pos);
    let mut text = match before.filter(|_| scene.lines.is_empty()) {
        Some(before) => NewText::like_end(before, at),
        None => NewText::like(scene, at),
    };
    // The position is at the middle of the letters.
    text.at.1 += MIDDLE * text.size;
    text
}
