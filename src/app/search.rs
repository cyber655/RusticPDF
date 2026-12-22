//! Finding text in the whole file.

use super::canvas::PlacedPage;
use super::theme::{self, Sketch};
use super::App;
use crate::geom::{Affine, Quad, quad_of};
use crate::scene::Scene;
use eframe::egui::{
    self, Align2, Color32, Key, Modifiers, Pos2, Rect, RichText, Sense, Shape, Stroke, TextEdit, Ui, style::ScrollAnimation,
    text::{CCursor, CCursorRange}, text_edit::TextEditState, vec2,
};
use lopdf::ObjectId;
use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

/// Reading pages may take this long in each frame, so that the window stays responsive.
const BUDGET: Duration = Duration::from_millis(8);
const FIELD_WIDTH: f32 = 200.0;

pub(super) struct Search {
    query: String,
    texts: HashMap<ObjectId, PageText>,
    /// The page, and which of the places on it.
    chosen: Option<(ObjectId, usize)>,
    /// Looks for the first place from this page on, until there is one.
    from: Option<usize>,
    /// Some pages have not been read yet.
    is_reading: bool,
    /// The chosen place should be brought into view.
    follow: bool,
    /// The field gets the keyboard, with everything in it marked.
    takes_focus: bool,
    /// The field has the keyboard.
    pub(super) is_typing: bool,
}

/// A letter of a page, in lower case.
#[derive(Clone, Copy)]
struct Letter {
    letter: char,
    /// `None` for the gap between two lines.
    place: Option<Place>,
}

#[derive(Clone, Copy)]
struct Place {
    line: usize,
    x0: f64,
    x1: f64,
}

/// Where a line is: its frame, and how far it goes below and above the baseline.
type Extent = (Affine, f64, f64);

/// Everything that can be found on a page.
struct PageText {
    version: u64,
    letters: Vec<Letter>,
    lines: Vec<Extent>,
    /// Where the text that is searched for is. It can go on in the next line.
    found: Vec<Vec<Quad>>,
}

/// Different signs that nobody tells apart when typing.
fn plain(c: char) -> char {
    match c {
        '‘' | '’' | '‚' => '\'',
        '“' | '”' | '„' => '"',
        '‐' | '‑' | '–' | '—' | '−' => '-',
        c if c.is_whitespace() => ' ',
        c => c,
    }
}

fn letters_of(query: &str) -> Vec<char> {
    let words: Vec<&str> = query.split_whitespace().collect();
    words.join(" ").chars().flat_map(|c| plain(c).to_lowercase()).collect()
}

impl PageText {
    fn read(scene: &Scene, version: u64) -> PageText {
        let mut out = PageText { version, letters: vec![], lines: vec![], found: vec![] };
        for l in scene.lines.iter().chain(&scene.scanned_lines) {
            let line = out.lines.len();
            out.lines.push((l.frame, l.descent * l.size, l.ascent * l.size));
            for u in &l.units {
                let width = (u.x1 - u.x0) / u.text.chars().count().max(1) as f64;
                for (i, c) in u.text.chars().enumerate() {
                    let x0 = u.x0 + i as f64 * width;
                    out.add(c, Some(Place { line, x0, x1: x0 + width }));
                }
            }
            out.add(' ', None);
        }
        out
    }

    fn add(&mut self, c: char, place: Option<Place>) {
        let c = plain(c);
        // Several spaces count as one.
        if c != ' ' || self.letters.last().is_some_and(|l| l.letter != ' ') {
            self.letters.extend(c.to_lowercase().map(|letter| Letter { letter, place }));
        }
    }

    fn find(&mut self, wanted: &[char]) {
        self.found.clear();
        let mut at = 0;
        while !wanted.is_empty() && at + wanted.len() <= self.letters.len() {
            let part = at..at + wanted.len();
            if self.letters[part.clone()].iter().map(|l| l.letter).eq(wanted.iter().copied()) {
                self.found.push(self.quads(&part));
                at = part.end;
            } else {
                at += 1;
            }
        }
    }

    /// The outline of some letters, one for each line.
    fn quads(&self, part: &Range<usize>) -> Vec<Quad> {
        let places: Vec<Place> = self.letters[part.clone()].iter().filter_map(|l| l.place).collect();
        let quad = |places: &[Place]| {
            let (frame, low, high) = &self.lines[places[0].line];
            let x0 = places.iter().map(|p| p.x0.min(p.x1)).fold(f64::MAX, f64::min);
            let x1 = places.iter().map(|p| p.x0.max(p.x1)).fold(f64::MIN, f64::max);
            quad_of(frame, x0, *low, x1, *high)
        };
        places.chunk_by(|a, b| a.line == b.line).map(quad).collect()
    }
}

/// Points of a page on the screen.
pub(super) fn on_screen(to_view: &Affine, page: Rect, zoom: f32, quad: &Quad) -> Vec<Pos2> {
    let point = |p: &(f64, f64)| {
        let (x, y) = to_view.apply(*p);
        page.min + vec2(x as f32, y as f32) * zoom
    };
    quad.iter().map(point).collect()
}

impl App {
    /// Open the search, or go back to its field.
    pub(super) fn start_search(&mut self) {
        if self.open.is_none() {
            return;
        }
        self.finish_edits();
        let from = self.current_index();
        let search = self.search.get_or_insert_with(|| Search {
            query: String::new(),
            texts: HashMap::new(),
            chosen: None,
            from: Some(from),
            is_reading: false,
            follow: false,
            takes_focus: true,
            is_typing: false,
        });
        search.takes_focus = true;
    }

    pub(super) fn close_search(&mut self) {
        self.search = None;
    }

    pub(super) fn is_typing_search(&self) -> bool {
        self.search.as_ref().is_some_and(|s| s.is_typing)
    }

    /// True until all pages have been read.
    pub(super) fn is_reading(&self) -> bool {
        self.search.as_ref().is_some_and(|s| s.is_reading || s.follow)
    }

    /// Read pages that are new or have changed, a few in every frame.
    pub(super) fn update_search(&mut self) {
        let Some(mut search) = self.search.take() else { return };
        let Some(open) = &self.open else { return };
        let pages = open.pdf.pages();
        let first = search.from.unwrap_or(self.canvas.current).min(pages.len());
        let wanted = letters_of(&search.query);
        let start = Instant::now();
        search.is_reading = false;
        for page in pages[first..].iter().chain(&pages[..first]) {
            let version = open.pdf.version(*page);
            if search.texts.get(page).is_none_or(|t| t.version != version) {
                if start.elapsed() > BUDGET {
                    search.is_reading = true;
                    self.ctx.request_repaint();
                    break;
                }
                let known = self.scenes.get(page).filter(|(v, _)| *v == version);
                let mut text = match known {
                    Some((_, scene)) => PageText::read(scene, version),
                    None => PageText::read(&Scene::build(&open.pdf, *page, &self.engine.std_widths), version),
                };
                text.find(&wanted);
                search.texts.insert(*page, text);
            }
            // The first place after the page in view, without waiting for the rest.
            if search.from.is_some() && !search.texts[page].found.is_empty() {
                (search.chosen, search.from, search.follow) = (Some((*page, 0)), None, true);
            }
        }
        // It may be gone after a change of the page.
        let is_there = |(page, i): &(ObjectId, usize)| {
            pages.contains(page) && search.texts.get(page).is_some_and(|t| *i < t.found.len())
        };
        search.chosen = search.chosen.filter(is_there);
        self.search = Some(search);
    }

    /// All places in the order of the pages.
    fn found_places(&self) -> Vec<(ObjectId, usize)> {
        let (Some(search), Some(open)) = (&self.search, &self.open) else { return vec![] };
        let count = |page: &ObjectId| search.texts.get(page).map_or(0, |t| t.found.len());
        open.pdf.pages().iter().flat_map(|page| (0..count(page)).map(|i| (*page, i))).collect()
    }

    /// Go to the next place, or to the one before. After the last comes the first.
    fn next_place(&mut self, step: isize) {
        let all = self.found_places();
        let Some(open) = &self.open else { return };
        let Some(search) = &mut self.search else { return };
        if all.is_empty() {
            return;
        }
        let at = match search.chosen.and_then(|c| all.iter().position(|p| *p == c)) {
            Some(i) => (i as isize + step).rem_euclid(all.len() as isize) as usize,
            None => {
                let before = &open.pdf.pages()[..self.canvas.current.min(open.pdf.pages().len())];
                all.iter().position(|(page, _)| !before.contains(page)).unwrap_or(0)
            }
        };
        (search.chosen, search.follow) = (Some(all[at]), true);
    }

    /// Mark all places on the visible pages, and bring the chosen one into view.
    pub(super) fn show_found(&mut self, ui: &Ui, visible: &[PlacedPage], places: &[PlacedPage]) {
        let (Some(search), Some(open)) = (&mut self.search, &self.open) else { return };
        let zoom = self.canvas.zoom;
        for PlacedPage { id, rect } in visible {
            let Some(text) = search.texts.get(id) else { continue };
            let to_view = open.pdf.page_box(*id).to_view();
            for (i, quads) in text.found.iter().enumerate() {
                let is_chosen = search.chosen == Some((*id, i));
                let fill = if is_chosen { [255, 130, 0, 110] } else { [255, 214, 0, 90] };
                let fill = Color32::from_rgba_unmultiplied(fill[0], fill[1], fill[2], fill[3]);
                let border = if is_chosen { Stroke::new(1.5, Color32::from_rgb(235, 105, 0)) } else { Stroke::NONE };
                for quad in quads {
                    ui.painter().add(Shape::convex_polygon(on_screen(&to_view, *rect, zoom, quad), fill, border));
                }
            }
        }
        if !std::mem::take(&mut search.follow) {
            return;
        }
        let Some((page, i)) = search.chosen else { return };
        let Some(place) = places.iter().find(|p| p.id == page) else { return };
        let to_view = open.pdf.page_box(page).to_view();
        let quads = search.texts[&page].found[i].iter();
        let points: Vec<Pos2> = quads.flat_map(|q| on_screen(&to_view, place.rect, zoom, q)).collect();
        let area = Rect::from_points(&points).expand2(vec2(30.0, 90.0));
        ui.scroll_to_rect_animation(area, None, ScrollAnimation::none());
        ui.ctx().request_repaint();
    }

    /// The field at the top of the pages. Only there while searching.
    pub(super) fn search_bar(&mut self) {
        if self.search.is_none() {
            return;
        }
        let all = self.found_places();
        let below = if self.has_bar() { 60.0 } else { 12.0 };
        let area = egui::Area::new(egui::Id::unique("search"))
            .order(egui::Order::Middle)
            .sense(Sense::click())
            .pivot(Align2::RIGHT_TOP)
            .fixed_pos(self.page_area().right_top() + vec2(-16.0, below));
        let (mut step, mut close) = (0, false);
        area.show(&self.ctx.clone(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if self.search_field(ui) {
                        step = if ui.input(|i| i.modifiers.shift) { -1 } else { 1 };
                    }
                    ui.add_space(6.0);
                    self.search_result(ui, &all);
                    for (symbol, name, by) in [(Sketch::Up, "Previous", -1), (Sketch::Down, "Next", 1)] {
                        let button = theme::sketch_button(ui, !all.is_empty(), symbol, name);
                        if button.on_hover_text(name).clicked() {
                            step = by;
                        }
                    }
                    if theme::sketch_button(ui, true, Sketch::Close, "Close the search").on_hover_text("Close (Esc)").clicked() {
                        close = true;
                    }
                });
            });
        });
        if close {
            self.close_search();
        } else if step != 0 {
            self.next_place(step);
        }
    }

    /// Returns true after Enter.
    fn search_field(&mut self, ui: &mut Ui) -> bool {
        let Some(search) = &mut self.search else { return false };
        // Taken away, or the field would lose the keyboard.
        let enter = search.is_typing
            && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Enter));
        let field = TextEdit::singleline(&mut search.query).hint_text("Find in this file").desired_width(FIELD_WIDTH);
        let field = ui.add(field.id(egui::Id::unique("search_field")));
        if std::mem::take(&mut search.takes_focus) {
            field.request_focus();
            let mut state = TextEditState::load(ui.ctx(), field.id).unwrap_or_default();
            let end = CCursor::new(search.query.chars().count());
            state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), end)));
            state.store(ui.ctx(), field.id);
        }
        let has_focus = field.has_focus();
        let starts_typing = !std::mem::replace(&mut search.is_typing, has_focus) && has_focus;
        if field.changed() {
            let wanted = letters_of(&search.query);
            search.texts.values_mut().for_each(|t| t.find(&wanted));
            // From where the user is, and not from the last place on.
            (search.chosen, search.from) = (None, (!wanted.is_empty()).then_some(self.canvas.current));
            ui.ctx().request_repaint();
        }
        if starts_typing {
            // The keys are for this field now.
            self.finish_edits();
            self.sidebar.leave();
        }
        enter
    }

    /// "3 of 12"
    fn search_result(&self, ui: &mut Ui, all: &[(ObjectId, usize)]) {
        let Some(search) = &self.search else { return };
        let more = if search.is_reading { "…" } else { "" };
        let text = match search.chosen.and_then(|c| all.iter().position(|p| *p == c)) {
            _ if letters_of(&search.query).is_empty() => String::new(),
            Some(i) => format!("{} of {}{more}", i + 1, all.len()),
            None if !all.is_empty() => format!("{}{more}", all.len()),
            None if search.is_reading => "Searching…".into(),
            None => "Not found".into(),
        };
        let color = if text == "Not found" { theme::palette(ui).danger } else { theme::palette(ui).weak };
        // As wide as most results, so that the buttons stay in their place.
        ui.allocate_ui_with_layout(vec2(74.0, theme::HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(74.0);
            ui.label(RichText::new(text).color(color));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_does_not_have_to_be_exact() {
        let letters = |s: &str| letters_of(s).into_iter().collect::<String>();
        assert_eq!(letters("  Two   Words "), "two words");
        assert_eq!(letters("“Größe” – it’s"), "\"größe\" - it's");
        assert_eq!(letters(" "), "");
    }

    #[test]
    fn text_goes_on_in_the_next_line() {
        let mut text = PageText { version: 0, letters: vec![], lines: vec![(Affine::IDENTITY, 0.0, 1.0); 2], found: vec![] };
        for (line, word) in ["One  big", "House"].into_iter().enumerate() {
            for (i, c) in word.chars().enumerate() {
                text.add(c, Some(Place { line, x0: i as f64, x1: i as f64 + 1.0 }));
            }
            text.add(' ', None);
        }
        text.find(&letters_of("BIG house"));
        assert_eq!(text.found.len(), 1);
        assert_eq!(text.found[0], [quad_of(&Affine::IDENTITY, 5.0, 0.0, 8.0, 1.0), quad_of(&Affine::IDENTITY, 0.0, 0.0, 5.0, 1.0)]);
        text.find(&letters_of("o"));
        assert_eq!(text.found.len(), 2);
    }
}
