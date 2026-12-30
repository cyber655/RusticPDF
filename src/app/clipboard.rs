//! Copying and pasting outside of text that is being typed. In there, the
//! text field does it.

use super::canvas::{PageMenu, PlacedPage, screen_to_view};
use super::sidebar::{count_of, page_numbers, rotate_entries};
use super::{App, Selected, cmd, cmd_shift};
use crate::document::Pdf;
use crate::edit::{self, Excerpt};
use crate::flow;
use crate::geom::{Quad, quad_contains};
use crate::group::Group;
use crate::pdfium::{Engine, View};
use crate::picture::{NewPicture, QUALITY};
use crate::scene::{Scene, Selection};
use crate::shape::Shape;
use anyhow::{Context as _, Result, ensure};
use eframe::egui::{
    self, Color32, ColorImage, Context, Event, Key, KeyboardShortcut, Modifiers, Pos2, Ui, ViewportCommand,
};
use lopdf::ObjectId;
use std::ops::Range;
use std::rc::Rc;

pub const COPY: KeyboardShortcut = cmd(Key::C);
pub const PASTE: KeyboardShortcut = cmd(Key::V);
/// Like other programs have it for text without its own look.
pub const PASTE_MATCHING: KeyboardShortcut = cmd_shift(Key::V);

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

/// The text that was copied last, with the look it had. The clipboard only has its
/// letters.
pub(super) struct CopiedText {
    excerpt: Rc<Excerpt>,
    /// What is in the clipboard, unless something else was copied since.
    text: String,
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
    /// What it shows, if that is pasted instead: pictures and shapes that were
    /// selected together. With the colors by which the picture is recognized.
    group: Option<(Rc<Excerpt>, Vec<Color32>)>,
}

impl CopiedPicture {
    /// What to paste for a picture with as many pixels.
    fn group_in(&self, image: &ColorImage) -> Option<Rc<Excerpt>> {
        // The clipboard may change colors a little.
        let is_like = |(a, b): (&Color32, &Color32)| {
            a.to_array().into_iter().zip(b.to_array()).all(|(a, b)| a.abs_diff(b) <= 8)
        };
        let (excerpt, colors) = self.group.as_ref()?;
        colors.iter().zip(&samples(image)).all(is_like).then(|| excerpt.clone())
    }
}

/// Colors from all over a picture.
fn samples(image: &ColorImage) -> Vec<Color32> {
    const STEPS: usize = 32;
    let [width, height] = image.resolution();
    let at = |step: usize, size: usize| (2 * step + 1) * size / (2 * STEPS);
    let places = (0..STEPS * STEPS).map(|i| at(i / STEPS, height) * width + at(i % STEPS, width));
    places.filter_map(|i| image.pixels().get(i).copied()).collect()
}

/// On a Mac it is ⌘C, but many people are used to Ctrl from other systems.
pub fn accept_ctrl(ctx: &Context) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let paste = ctx.input_mut(|i| {
        for event in &mut i.events {
            let Event::Key { key, pressed: true, modifiers, .. } = event else { continue };
            match (*key, *modifiers) {
                (Key::C, Modifiers::CTRL) => *event = Event::Copy,
                (Key::X, Modifiers::CTRL) => *event = Event::Cut,
                (Key::V, m) if m == Modifiers::CTRL.plus(Modifiers::SHIFT) => *modifiers = PASTE_MATCHING.modifiers,
                _ => {}
            }
        }
        i.consume_key(Modifiers::CTRL, Key::V)
    });
    if paste {
        ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
    }
}

pub(super) fn copy_button(ui: &mut Ui) -> bool {
    let clicked = ui.add(egui::Button::new("Copy").shortcut_text(ui.ctx().format_shortcut(&COPY))).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// The menu entry. The content comes back as an event, like with the keyboard.
pub fn paste_button(ui: &mut Ui) -> bool {
    paste_entry(ui, "Paste", &PASTE)
}

fn paste_entry(ui: &mut Ui, name: &str, shortcut: &KeyboardShortcut) -> bool {
    let button = egui::Button::new(name).shortcut_text(ui.ctx().format_shortcut(shortcut));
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
            Some(text) if !is_blank(&text) => self.paste_text(&text),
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
        if let Selection::Group(group) = &selected.sel {
            self.copy_group(&scene, &selected.sel, group);
            return;
        }
        if !scene.parts(&selected.sel).iter().all(|(line, _)| scene.is_readable(*line)) {
            self.error(anyhow::anyhow!("This PDF does not say which letters this text contains, so it cannot be copied."));
            return;
        }
        let text = match &selected.sel {
            Selection::Text { line, units } => scene.text(*line, units.clone()).trim().to_string(),
            Selection::Paragraph(lines) => flow::text_of(&scene, lines),
            Selection::Picture(_) | Selection::Drawing(_) | Selection::Group(_) => {
                return self.copy_as_picture(&scene, &selected.sel, None);
            }
        };
        if !text.is_empty() {
            self.remember_look(&text, &scene, &scene.parts(&selected.sel));
            self.ctx.copy_text(text);
        }
    }

    /// In here, all of it is pasted the way it looks. Other programs get its text or,
    /// if there is none, a picture.
    fn copy_group(&mut self, scene: &Scene, sel: &Selection, group: &Group) {
        let Some(open) = &self.open else { return };
        let excerpt = match Excerpt::of(&open.pdf, scene, group) {
            Ok(excerpt) => Rc::new(excerpt),
            Err(e) => return self.error(e.context("This could not be copied")),
        };
        let text = group.text(scene);
        if text.is_empty() {
            return self.copy_as_picture(scene, sel, Some(excerpt));
        }
        self.copied_text = Some(CopiedText { excerpt, text: text.clone() });
        self.ctx.copy_text(text);
        let paste = self.ctx.format_shortcut(&PASTE);
        self.notify(format!("Copied everything that is selected. {paste} pastes it here or into another tab."));
    }

    /// Remember how copied text looks: ranges of units in some lines.
    pub(super) fn remember_look(&mut self, text: &str, scene: &Scene, parts: &[(usize, Range<usize>)]) {
        let Some(open) = &self.open else { return };
        // If that is not possible, there still are the letters in the clipboard.
        let excerpt = Excerpt::new(&open.pdf, scene, parts).ok();
        self.copied_text = excerpt.map(|e| CopiedText { excerpt: Rc::new(e), text: text.trim().into() });
    }

    /// The same for a part of the text that is being typed.
    pub(super) fn remember_typed(&mut self, text: &str, part: &Range<usize>) {
        match self.typed_letters(part) {
            Some((scene, parts)) => self.remember_look(text, &scene, &parts),
            None => self.copied_text = None,
        }
    }

    /// Copy the box around a picture or shape the way it looks, with everything
    /// that is in front of it and behind it. A `group` has more to paste in here.
    fn copy_as_picture(&mut self, scene: &Scene, sel: &Selection, group: Option<Rc<Excerpt>>) {
        let Some(open) = &self.open else { return };
        let to_view = scene.page_box.to_view();
        let quad = scene.quad(sel).map(|p| to_view.apply(p));
        // Half of a line is outside of the box it belongs to.
        let thickness = match sel {
            Selection::Drawing(all) => Shape::of(scene, all).and_then(|s| s.thickness).unwrap_or(0.0),
            Selection::Group(group) => group.thickness(scene),
            _ => 0.0,
        };
        match picture_of(&open.pdf, &self.engine, scene.page, &quad, thickness / 2.0) {
            Ok((image, size)) => {
                let what = if group.is_some() { "Copied everything that is selected" } else { "Copied as a picture" };
                let group = group.map(|excerpt| (excerpt, samples(&image)));
                self.copied_picture = Some(CopiedPicture { pixels: image.resolution(), size, group });
                self.copied_text = None;
                self.ctx.copy_image(image);
                let paste = self.ctx.format_shortcut(&PASTE);
                self.notify(format!("{what}. {paste} pastes it here or into another tab."));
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
                self.copied_text = None;
                let paste = self.ctx.format_shortcut(&PASTE);
                let pages = count_of(ids.len());
                self.notify(format!(
                    "Copied {pages}. {paste} pastes into this file or into another tab. In a new tab, it starts a new document."
                ));
            }
            Err(e) => self.error(e.context("The pages could not be copied")),
        }
    }

    /// Insert pages if they were pasted, or start a new file with them on the start page.
    /// Returns false if it was something else.
    pub(super) fn paste_pages(&mut self) -> bool {
        let Some(copied) = &self.copied_pages else { return false };
        let is_meant = |e: &Event| matches!(e, Event::Paste(text) if text.trim() == copied.text);
        let is_pasted = self.ctx.input(|i| i.events.iter().any(is_meant));
        if is_pasted && self.open.is_some() {
            self.insert_copied_pages();
        } else if is_pasted {
            self.open_copied_pages();
        }
        is_pasted
    }

    /// Show them as a new file. It gets its place when it is saved.
    fn open_copied_pages(&mut self) {
        let Some(copied) = &self.copied_pages else { return };
        let pages = count_of(copied.count());
        match Pdf::with_pages_of(&copied.pdf) {
            Ok(pdf) => {
                self.show_file(pdf, self.unused_name().into(), true);
                self.notify(format!("Pasted {pages} as a new document. It is not saved yet."));
            }
            Err(e) => self.error(e.context("The pages could not be pasted")),
        }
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

    /// Ask for the content of the clipboard. Text in there gets the look of the page.
    pub(super) fn paste_matching(&mut self) {
        self.expect_matching();
        self.ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
    }

    fn expect_matching(&mut self) {
        self.matches_until = Some(self.ctx.input(|i| i.time) + 1.0);
    }

    /// In the text at the place, it always looks like that. On an empty place, text
    /// that was copied here keeps its look, unless it should match the page. All
    /// other text has none. Together with pictures or shapes it always keeps it, as
    /// they cannot go into text.
    fn paste_text(&mut self, text: &str) {
        let now = self.ctx.input(|i| i.time);
        let matches = self.matches_until.take().is_some_and(|until| now < until);
        self.placing_text = false;
        self.cancel_drawing();
        let place = self.paste_place();
        let copied = self.copied_text.as_ref().filter(|c| !matches && c.text == text.trim());
        let excerpt = copied.map(|c| c.excerpt.clone());
        // The text field that opens here takes what is pasted, still in this frame.
        if excerpt.as_ref().is_none_or(|e| e.has_only_text())
            && let Some((pos, page)) = place
            && self.type_at(pos, page)
        {
            if excerpt.is_some() && self.editor.is_some() {
                let paste = self.ctx.format_shortcut(&PASTE);
                self.notify(format!("Matched to the text here. On an empty place, {paste} keeps the original look."));
            }
            return;
        }
        self.finish_edits();
        let Some((pos, page)) = place.or_else(|| self.middle_of_view()) else { return };
        match excerpt {
            Some(excerpt) => self.place_excerpt(&excerpt, text, (pos, page), place.is_some()),
            None => self.type_new_text_at(pos, page),
        }
    }

    /// Put what was copied on the page the way it looked. It starts at the place, or
    /// has its middle there. `text` is all text in it.
    fn place_excerpt(&mut self, excerpt: &Excerpt, text: &str, (pos, page): Place, starts_there: bool) {
        let Some(scene) = self.scene(page.id) else { return };
        let Some(open) = &mut self.open else { return };
        let (width, height) = excerpt.size();
        let own = if starts_there { (0.0, excerpt.first_line() / 2.0) } else { (width / 2.0, height / 2.0) };
        let (page_width, page_height) = scene.page_box.size();
        let at = screen_to_view(page.rect, self.canvas.zoom, pos);
        let at = (
            (at.0 - own.0).clamp(0.0, (page_width - width).max(0.0)),
            (at.1 - own.1).clamp(0.0, (page_height - height).max(0.0)),
        );
        if let Err(e) = excerpt.put(&mut open.pdf, &scene, at) {
            open.pdf.rollback();
            self.error(e.context("This could not be pasted"));
            return;
        }
        let text = text.trim().replace('\n', " ");
        let label = if excerpt.has_only_text() { "Paste text" } else { "Paste" };
        open.pdf.commit_about(label, if text.is_empty() { "Pictures and shapes".into() } else { format!("“{text}”") });
        let sel = self.scene(page.id).and_then(|now| {
            if excerpt.is_group() {
                return Group::added(&now, &scene).select(&now, self.granularity);
            }
            let lines = edit::new_lines(&now, scene.runs.len());
            (!lines.is_empty()).then_some(Selection::Paragraph(lines))
        });
        self.selected = sel.map(|sel| Selected { page: page.id, sel });

        let look = if excerpt.is_white() {
            "This text is white, so you may not see it here."
        } else {
            "Pasted with its original look."
        };
        let keys = self.ctx.format_shortcut(&PASTE_MATCHING);
        self.notify(match (excerpt.has_only_text(), text.is_empty()) {
            (true, _) => format!("{look} With {keys}, it matches the text on this page."),
            (false, false) => format!("{look} {keys} pastes only its text, which then matches this page."),
            (false, true) => look.into(),
        });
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
            if let Some(excerpt) = copied.and_then(|c| c.group_in(image)) {
                self.finish_edits();
                self.placing_text = false;
                if let Some(place) = at.or_else(|| self.middle_of_view()) {
                    self.place_excerpt(&excerpt, "", place, false);
                }
                return;
            }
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
        let Some(PageMenu { at, can_paste, can_copy }) = self.canvas.menu else { return };
        let (mut copy, mut paste, mut matches, mut turn) = (false, false, false, None);
        // Without a look of its own, text always matches.
        let has_look = self.copied_text.is_some();
        let menu = super::theme::context_menu(bg).show(|ui| {
            copy = can_copy && copy_button(ui);
            paste = can_paste && paste_button(ui);
            matches = can_paste && has_look && paste_entry(ui, "Paste and match style", &PASTE_MATCHING);
            if can_copy || can_paste {
                ui.separator();
            }
            turn = rotate_entries(ui, "page");
            if turn.is_some() {
                ui.close();
            }
        });
        if copy || paste || matches || turn.is_some() || menu.is_none() {
            self.canvas.menu = None;
        }
        if copy {
            self.copy_selected();
        }
        if matches {
            self.expect_matching();
        }
        if paste || matches {
            self.paste_next_at(Some(at));
        }
        if let Some(degrees) = turn {
            self.rotate_page(at.1.id, degrees);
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
