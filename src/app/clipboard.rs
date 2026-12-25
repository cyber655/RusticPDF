//! Copying and pasting outside of text that is being typed. In there, the
//! text field does it.

use super::canvas::PlacedPage;
use super::sidebar::{count_of, page_numbers};
use super::{App, cmd};
use crate::document::Pdf;
use crate::flow;
use crate::geom::{Quad, quad_contains};
use crate::pdfium::{Engine, View};
use crate::picture::{NewPicture, QUALITY};
use crate::scene::{Scene, Selection};
use crate::shape::Shape;
use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, ColorImage, Context, Event, Key, KeyboardShortcut, Modifiers, Pos2, Ui, ViewportCommand};
use lopdf::ObjectId;

pub const COPY: KeyboardShortcut = cmd(Key::C);
pub const PASTE: KeyboardShortcut = cmd(Key::V);

/// Pixels per point of a copied picture: enough to print it.
const SHARPNESS: f64 = 300.0 / 72.0;
/// But no more than this many along its longer side.
const MOST_PIXELS: f64 = 4000.0;

/// A position on the screen, and the page there.
type Place = (Pos2, PlacedPage);

/// Where a menu wants something to be pasted.
pub struct Target {
    /// Otherwise in the middle of what is visible.
    at: Option<Place>,
    /// The content comes back a little later, or never.
    until: f64,
}

/// Copied pages. They stay as they were when they were copied, and can go into
/// any file, also after theirs was closed.
pub(super) struct CopiedPages {
    pdf: Pdf,
    /// The text in the clipboard that stands for them. Once something else is
    /// copied, in any program, there is another one.
    text: String,
}

impl CopiedPages {
    pub(super) fn count(&self) -> usize {
        self.pdf.pages().len()
    }
}

/// The picture that was copied last. It is pasted as large as it was, while one
/// from another program only has its pixels.
pub(super) struct CopiedPicture {
    pixels: [usize; 2],
    /// In points.
    size: (f64, f64),
}

/// On a Mac it is ⌘C, but many people are used to Ctrl from other systems.
pub fn accept_ctrl(ctx: &Context) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let paste = ctx.input_mut(|i| {
        for event in &mut i.events {
            let Event::Key { key, pressed: true, modifiers: Modifiers::CTRL, .. } = event else { continue };
            match key {
                Key::C => *event = Event::Copy,
                Key::X => *event = Event::Cut,
                _ => {}
            }
        }
        i.consume_key(Modifiers::CTRL, Key::V)
    });
    if paste {
        ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
    }
}

fn copy_button(ui: &mut Ui) -> bool {
    let clicked = ui.add(egui::Button::new("Copy").shortcut_text(ui.ctx().format_shortcut(&COPY))).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// The menu entry. The content comes back as an event, like with the keyboard.
pub fn paste_button(ui: &mut Ui) -> bool {
    let button = egui::Button::new("Paste").shortcut_text(ui.ctx().format_shortcut(&PASTE));
    let clicked = ui.add(button).clicked();
    if clicked {
        ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
        ui.close();
    }
    clicked
}

impl App {
    /// The keys for it, while no text is being typed.
    pub(super) fn copy_or_paste(&mut self) {
        let (copy, text) = self.ctx.input(|i| {
            let text = i.events.iter().find_map(|e| if let Event::Paste(t) = e { Some(t.clone()) } else { None });
            (i.events.iter().any(|e| matches!(e, Event::Copy)), text)
        });
        if copy && self.selected.is_none() && self.sidebar.active {
            self.copy_pages();
        } else if copy {
            self.copy_selected();
        }
        if self.paste_picture() || self.paste_pages() {
            return;
        }
        match text {
            Some(text) if !is_blank(&text) => self.start_pasting(),
            Some(_) => {
                if let Some(image) = (self.clipboard_picture)() {
                    self.place_pasted(&image);
                }
            }
            None => {}
        }
    }

    fn copy_selected(&mut self) {
        self.finish_adjust();
        let Some(selected) = self.selected.clone() else { return };
        let Some(scene) = self.scene(selected.page) else { return };
        if !scene.parts(&selected.sel).iter().all(|(line, _)| scene.is_readable(*line)) {
            self.error(anyhow::anyhow!("This PDF does not say which letters this text contains, so it cannot be copied."));
            return;
        }
        let text = match &selected.sel {
            Selection::Text { line, units } => scene.text(*line, units.clone()).trim().to_string(),
            Selection::Paragraph(lines) => flow::text_of(&scene, lines),
            Selection::Picture(_) | Selection::Drawing(_) => return self.copy_as_picture(&scene, &selected.sel),
        };
        if !text.is_empty() {
            self.ctx.copy_text(text);
        }
    }

    /// Copy the box around a picture or shape the way it looks, with everything
    /// that is in front of it and behind it.
    fn copy_as_picture(&mut self, scene: &Scene, sel: &Selection) {
        let Some(open) = &self.open else { return };
        let to_view = scene.page_box.to_view();
        let quad = scene.quad(sel).map(|p| to_view.apply(p));
        // Half of a line is outside of the box it belongs to.
        let thickness = match sel {
            Selection::Drawing(all) => Shape::of(scene, all).and_then(|s| s.thickness).unwrap_or(0.0),
            _ => 0.0,
        };
        match picture_of(&open.pdf, &self.engine, scene.page, &quad, thickness / 2.0) {
            Ok((image, size)) => {
                self.copied_picture = Some(CopiedPicture { pixels: image.resolution(), size });
                self.ctx.copy_image(image);
                let paste = self.ctx.format_shortcut(&PASTE);
                self.notify(format!("Copied as a picture. {paste} pastes it here or into another tab."));
            }
            Err(e) => self.error(e.context("This could not be copied")),
        }
    }

    /// Copy the pages that are selected in the list.
    pub(super) fn copy_pages(&mut self) {
        self.finish_edits();
        let Some(open) = &self.open else { return };
        let mut ids = self.sidebar.selected.clone();
        ids.retain(|p| open.pdf.pages().contains(p));
        if ids.is_empty() {
            return;
        }
        let text = format!("{} of “{}”", page_numbers(open.pdf.pages(), &ids), open.name());
        match open.pdf.extract(&ids) {
            Ok(pdf) => {
                self.ctx.copy_text(text.clone());
                self.copied_pages = Some(CopiedPages { pdf, text });
                let paste = self.ctx.format_shortcut(&PASTE);
                self.notify(format!("Copied {}. {paste} pastes into this file or into another tab.", count_of(ids.len())));
            }
            Err(e) => self.error(e.context("The pages could not be copied")),
        }
    }

    /// Insert pages if they were pasted. Returns false if it was something else.
    pub(super) fn paste_pages(&mut self) -> bool {
        let Some(copied) = &self.copied_pages else { return false };
        let is_meant = |e: &Event| matches!(e, Event::Paste(text) if text.trim() == copied.text);
        let is_pasted = self.ctx.input(|i| i.events.iter().any(is_meant));
        if is_pasted {
            self.insert_copied_pages();
        }
        is_pasted
    }

    /// They go after the pages selected in the list, or else after the one in view.
    pub(super) fn insert_copied_pages(&mut self) {
        self.finish_edits();
        let (Some(copied), Some(open)) = (&self.copied_pages, &mut self.open) else { return };
        let is_selected = |p: &ObjectId| self.sidebar.active && self.sidebar.selected.contains(p);
        let before = open.pdf.pages().iter().rposition(is_selected).unwrap_or(self.canvas.current);
        let added = open.pdf.insert_document(&copied.pdf, before + 1);
        open.pdf.commit_about("Paste pages", copied.text.clone());
        self.notify(format!("Pasted {}", count_of(added.len())));
        self.show_added(added);
        self.sidebar.active = true;
    }

    /// What is pasted next goes to this place, or to the middle of what is
    /// visible, because the pointer is where a menu was.
    pub(super) fn paste_next_at(&mut self, at: Option<Place>) {
        self.paste_target = Some(Target { at, until: self.ctx.input(|i| i.time) + 1.0 });
    }

    /// Where to paste: where a menu was opened or at the pointer. Otherwise it
    /// goes to the middle of what is visible.
    fn paste_place(&mut self) -> Option<Place> {
        let now = self.ctx.input(|i| i.time);
        if let Some(target) = self.paste_target.take().filter(|t| now < t.until) {
            return target.at;
        }
        let pointer = self.ctx.input(|i| i.pointer.hover_pos()).filter(|p| self.page_area().contains(*p));
        pointer.and_then(|p| Some((p, self.page_at(p)?)))
    }

    pub(super) fn middle_of_view(&self) -> Option<Place> {
        let page = self.open.as_ref()?.pdf.pages().get(self.current_index()).copied()?;
        let rect = self.page_rect(page)?;
        Some((rect.intersect(self.page_area()).center(), PlacedPage { id: page, rect }))
    }

    /// Open the text at the place, or new text if there is none. Its text
    /// field then takes what is pasted, still in this frame.
    fn start_pasting(&mut self) {
        self.placing_text = false;
        self.cancel_drawing();
        if let Some((pos, page)) = self.paste_place() {
            if !self.type_at(pos, page) {
                self.type_new_text_at(pos, page);
            }
            return;
        }
        self.finish_edits();
        if let Some((pos, page)) = self.middle_of_view() {
            self.type_new_text_at(pos, page);
        }
    }

    /// Put a pasted picture on the page. Returns false if none was pasted.
    pub(super) fn paste_picture(&mut self) -> bool {
        let pasted = self.ctx.input(|i| {
            i.events.iter().rev().find_map(|e| if let Event::PasteImage(image) = e { Some(image.clone()) } else { None })
        });
        let Some(image) = pasted else { return false };
        self.place_pasted(&image);
        true
    }

    fn place_pasted(&mut self, image: &ColorImage) {
        if self.open.is_some() {
            let at = self.paste_place();
            let copied = self.copied_picture.as_ref().filter(|c| c.pixels == image.resolution());
            let size = copied.map(|c| c.size);
            let mut picture = NewPicture::pasted(image);
            if size.is_some() {
                // It has many pixels, which would make the file large.
                picture = picture.map(|p| p.packed(QUALITY));
            }
            self.place_picture(picture, "Pasted".into(), at, size);
        }
    }

    /// The menu of a right-click where there is no text.
    pub(super) fn page_menu(&mut self, bg: &egui::Response) {
        let (at, can_copy) = (self.canvas.paste_at, self.canvas.can_copy);
        if at.is_none() && !can_copy {
            return;
        }
        let (mut copy, mut paste) = (false, false);
        let menu = super::theme::context_menu(bg).show(|ui| {
            copy = can_copy && copy_button(ui);
            paste = at.is_some() && paste_button(ui);
        });
        if copy || paste || menu.is_none() {
            (self.canvas.paste_at, self.canvas.can_copy) = (None, false);
        }
        if copy {
            self.copy_selected();
        }
        if paste {
            self.paste_next_at(at);
        }
    }
}

/// What a part of a page looks like, and its size in points. `quad` is as
/// displayed, and gets larger by `margin` on all sides.
fn picture_of(pdf: &Pdf, engine: &Engine, page: ObjectId, quad: &Quad, margin: f64) -> Result<(ColorImage, (f64, f64))> {
    let (width, height) = pdf.page_box(page).size();
    let range = |values: [f64; 4], end: f64| {
        let from = values.iter().copied().fold(f64::MAX, f64::min) - margin;
        let to = values.iter().copied().fold(f64::MIN, f64::max) + margin;
        (from.clamp(0.0, end), to.clamp(0.0, end))
    };
    let ((left, right), (top, bottom)) = (range(quad.map(|p| p.0), width), range(quad.map(|p| p.1), height));
    let size = (right - left, bottom - top);
    ensure!(size.0 > 0.0 && size.1 > 0.0, "It is not on the page");

    let scale = SHARPNESS.min(MOST_PIXELS / size.0.max(size.1));
    let pixels = [size.0, size.1].map(|v| (v * scale).round().max(1.0) as u32);
    let view = View {
        page_px: [(width * scale) as f32, (height * scale) as f32],
        origin: [(left * scale) as f32, (top * scale) as f32],
        size: pixels,
    };
    let bytes = pdf.single_page(page);
    let mut image = engine.run(move |p| p.render(&bytes, 0, view)).context("It could not be drawn")?;

    // A turned box does not fill its picture. The rest is see-through.
    let is_upright = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 0.01 || (a.1 - b.1).abs() < 0.01;
    if !(0..4).all(|i| is_upright(quad[i], quad[(i + 1) % 4])) {
        for (i, pixel) in image.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % pixels[0] as usize, i / pixels[0] as usize);
            let at = (left + (x as f64 + 0.5) / scale, top + (y as f64 + 0.5) / scale);
            if !quad_contains(quad, at, margin) {
                *pixel = [0; 4];
            }
        }
    }
    Ok((ColorImage::from_rgba_unmultiplied(pixels.map(|v| v as usize), &image.rgba), size))
}

/// Some programs add a placeholder to a copied picture, which is no text.
fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c.is_control() || c == '\u{FFFC}')
}
