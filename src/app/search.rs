//! Finding text in the whole file, or only its links.

use super::canvas::{PlacedPage, view_to_screen};
use super::links::place_name;
use super::theme::{self, Sketch};
use super::toolbar_number::Typed;
use super::App;
use crate::document::Pdf;
use crate::geom::{Affine, Point, Quad, quad_of};
use crate::link::{self, Link, Target};
use crate::scene::{Bounds, Scene};
use eframe::egui::{
    self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, RichText, Role, ScrollArea, Sense, Shape, Stroke, TextEdit, Ui,
    WidgetInfo, style::ScrollAnimation, text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping},
    text_edit::TextEditState, vec2,
};
use lopdf::ObjectId;
use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

/// Reading pages may take this long in each frame, so that the window stays responsive.
const BUDGET: Duration = Duration::from_millis(8);
const FIELD_WIDTH: f32 = 170.0;
/// As wide as most results, so that the buttons stay in their place.
const RESULT_WIDTH: f32 = 90.0;
/// Height of a row in the list of all places.
const ROW: f32 = 26.0;
/// Room for the scroll bar beside the rows.
const BESIDE: f32 = 6.0;
/// How many letters the list shows before and after a place. What does not fit is cut off.
const BEFORE: usize = 14;
const AFTER: usize = 60;

/// What the search does with the panel at the right, where the list of all places is.
#[derive(Clone, Copy, PartialEq)]
enum ListPanel {
    /// Unfolds it as soon as something is found.
    Waiting,
    /// Has unfolded it, and folds it away again at the end.
    Unfolded,
    /// Nothing any more: the user has folded it away or back in the meantime.
    LeftAlone,
}

pub(super) struct Search {
    query: String,
    /// Finds links with this text or address, or all of them without a text.
    only_links: bool,
    texts: HashMap<ObjectId, PageText>,
    /// The page, and which of the places on it.
    chosen: Option<(ObjectId, usize)>,
    /// Looks for the first place from this page on, until there is one.
    from: Option<usize>,
    /// Some pages have not been read yet.
    is_reading: bool,
    /// The chosen place should be brought into view.
    follow: bool,
    /// The same in the list of all places, as soon as that is visible.
    list_follows: bool,
    /// The list shows only the pages, and how many places are on each.
    only_pages: bool,
    panel: ListPanel,
    /// The field gets the keyboard, with everything in it marked.
    takes_focus: bool,
    /// The field has the keyboard.
    pub(super) is_typing: bool,
}

impl Search {
    fn go_to(&mut self, place: (ObjectId, usize)) {
        (self.chosen, self.from) = (Some(place), None);
        (self.follow, self.list_follows) = (true, true);
    }

    fn wanted(&self) -> Wanted {
        Wanted { letters: letters_of(&self.query), only_links: self.only_links }
    }
}

/// What is searched for.
struct Wanted {
    letters: Vec<char>,
    only_links: bool,
}

impl Wanted {
    fn is_nothing(&self) -> bool {
        self.letters.is_empty() && !self.only_links
    }
}

/// A letter of a page, in lower case.
#[derive(Clone, Copy)]
struct Letter {
    letter: char,
    /// As it is on the page. `None` if it belongs to the letter before: some
    /// become two in lower case.
    written: Option<char>,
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
    links: Vec<LinkText>,
    /// All places of what is searched for.
    found: Vec<Found>,
}

struct LinkText {
    /// What is written there. Nothing if it is only on a picture.
    text: String,
    link: Link,
}

struct Found {
    what: What,
    /// Its outlines. Text can go on in the next line.
    quads: Vec<Quad>,
}

#[derive(Debug, PartialEq)]
enum What {
    /// Which of the letters.
    Text(Range<usize>),
    /// Which of the links.
    Link(usize),
}

/// A row in the list of all places.
enum Row {
    /// Its number.
    Page(usize),
    Place(ObjectId, usize),
    /// A page instead of all the places on it.
    Sum { page: ObjectId, number: usize, count: usize },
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
    fn read(pdf: &Pdf, scene: &Scene, version: u64) -> PageText {
        let mut out = PageText { version, letters: vec![], lines: vec![], links: vec![], found: vec![] };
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
        out.links = out.with_text(link::all(pdf, scene.page));
        out
    }

    /// Links with the text they are on, in the order of the text.
    fn with_text(&self, links: Vec<Link>) -> Vec<LinkText> {
        let read = |link: Link| {
            let is_on = |l: &Letter| l.place.is_some_and(|p| link.is_at(self.middle(&p)));
            let letters: Vec<&Letter> = self.letters.iter().filter(|l| is_on(l)).collect();
            let mut text = String::new();
            for line in letters.chunk_by(|a, b| a.place.map(|p| p.line) == b.place.map(|p| p.line)) {
                text.extend(line.iter().filter_map(|l| l.written).chain([' ']));
            }
            let words: Vec<&str> = text.split_whitespace().collect();
            let first = self.letters.iter().position(is_on).unwrap_or(usize::MAX);
            (first, LinkText { text: words.join(" "), link })
        };
        let mut out: Vec<(usize, LinkText)> = links.into_iter().map(read).collect();
        out.sort_by_key(|(first, _)| *first);
        out.into_iter().map(|(_, link)| link).collect()
    }

    fn middle(&self, place: &Place) -> Point {
        let (frame, low, high) = &self.lines[place.line];
        frame.apply(((place.x0 + place.x1) / 2.0, (low + high) / 2.0))
    }

    fn add(&mut self, c: char, place: Option<Place>) {
        let sign = plain(c);
        // Several spaces count as one.
        if sign != ' ' || self.letters.last().is_some_and(|l| l.letter != ' ') {
            let mut written = Some(if sign == ' ' { ' ' } else { c });
            self.letters.extend(sign.to_lowercase().map(|letter| Letter { letter, written: written.take(), place }));
        }
    }

    fn find(&mut self, wanted: &Wanted) {
        self.found = if wanted.only_links { self.links_with(&wanted.letters) } else { self.places_of(&wanted.letters) };
    }

    fn places_of(&self, wanted: &[char]) -> Vec<Found> {
        let mut found = vec![];
        let mut at = 0;
        while !wanted.is_empty() && at + wanted.len() <= self.letters.len() {
            let part = at..at + wanted.len();
            if self.letters[part.clone()].iter().map(|l| l.letter).eq(wanted.iter().copied()) {
                at = part.end;
                found.push(Found { quads: self.quads(&part), what: What::Text(part) });
            } else {
                at += 1;
            }
        }
        found
    }

    /// The links that have this in their text or address.
    fn links_with(&self, wanted: &[char]) -> Vec<Found> {
        let wanted: String = wanted.iter().collect();
        let has = |text: &str| letters_of(text).iter().collect::<String>().contains(&wanted);
        let is_wanted = |l: &LinkText| has(&l.text) || matches!(&l.link.target, Target::Address(a) if has(a));
        let links = self.links.iter().enumerate().filter(|(_, l)| is_wanted(l));
        links.map(|(i, l)| Found { what: What::Link(i), quads: l.link.areas.iter().map(Bounds::corners).collect() }).collect()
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

    /// What the list shows: the place itself, and what is before and after it.
    fn row(&self, found: &Found, pages: &[ObjectId]) -> [String; 3] {
        let link = match &found.what {
            What::Text(part) => return self.around(part),
            What::Link(i) => &self.links[*i],
        };
        let place = place_name(&link.link.target, pages).unwrap_or_default();
        // Many links are written out. Those on a picture have no text.
        if place.contains(&link.text) {
            return [String::new(), place, String::new()];
        }
        // Nearly all addresses begin like this, so it would only take up room.
        let short = place.strip_prefix("https://").unwrap_or(&place);
        [String::new(), link.text.clone(), format!(" – {short}")]
    }

    /// What is written before some letters, there, and after them.
    fn around(&self, part: &Range<usize>) -> [String; 3] {
        let mut start = part.start.saturating_sub(BEFORE);
        // Not from the middle of a word on.
        if start > 0 && let Some(space) = (start - 1..part.start).find(|i| self.letters[*i].letter == ' ') {
            start = space + 1;
        }
        let end = (part.end + AFTER).min(self.letters.len());
        let text = |part: Range<usize>| self.letters[part].iter().filter_map(|l| l.written).collect();
        [start..part.start, part.clone(), part.end..end].map(text)
    }
}

/// Points of a page on the screen.
pub(super) fn on_screen(to_view: &Affine, page: Rect, zoom: f32, quad: &Quad) -> Vec<Pos2> {
    quad.iter().map(|p| view_to_screen(page, zoom, to_view.apply(*p))).collect()
}

/// The heading above the places on a page.
fn page_row(ui: &mut Ui, number: usize) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    let text = format!("Page {number}");
    r.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
    let palette = theme::palette(ui);
    let left = rect.left_center();
    theme::paint_sketch(ui, left + vec2(5.0, 0.0), Sketch::Page, 14.0, palette.strong);
    ui.painter().text(left + vec2(16.0, 0.0), Align2::LEFT_CENTER, text, theme::semibold(13.0), palette.strong);
}

/// The background of a row that leads to a place. Returns where it is, and true after a click.
fn link_row(ui: &mut Ui, name: &str, is_chosen: bool) -> (Rect, bool) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width() - BESIDE, ROW), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, is_chosen, name));
    let palette = theme::palette(ui);
    if is_chosen {
        ui.painter().rect_filled(rect, 6, palette.tint);
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 6, palette.field);
    }
    (rect, r.clicked())
}

/// A page with the number of places on it. Returns true after a click.
fn sum_row(ui: &mut Ui, number: usize, count: usize, is_chosen: bool) -> bool {
    let page = format!("Page {number}");
    let places = format!("{count} {}", if count == 1 { "place" } else { "places" });
    let (rect, is_clicked) = link_row(ui, &format!("{page}, {places}"), is_chosen);
    let palette = theme::palette(ui);
    let inside = rect.shrink2(vec2(8.0, 0.0));
    ui.painter().text(inside.left_center(), Align2::LEFT_CENTER, page, theme::medium(13.0), palette.strong);
    ui.painter().text(inside.right_center(), Align2::RIGHT_CENTER, places, FontId::proportional(13.0), palette.weak);
    is_clicked
}

/// A place with the text around it. Returns true after a click.
fn place_row(ui: &mut Ui, [before, found, after]: &[String; 3], is_chosen: bool) -> bool {
    let (rect, is_clicked) = link_row(ui, format!("{before}{found}{after}").trim(), is_chosen);
    let palette = theme::palette(ui);
    let mut job = LayoutJob { wrap: TextWrapping::truncate_at_width(rect.width() - 16.0), ..Default::default() };
    let beside = TextFormat::simple(FontId::proportional(13.0), palette.weak);
    job.append(before, 0.0, beside.clone());
    job.append(found, 0.0, TextFormat::simple(theme::medium(13.0), palette.strong));
    job.append(after, 0.0, beside);
    let galley = ui.painter().layout_job(job);
    let at = Align2::LEFT_CENTER.anchor_size(rect.left_center() + vec2(8.0, 0.0), galley.size()).min;
    ui.painter().galley(at, galley, palette.weak);
    is_clicked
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
            only_links: false,
            texts: HashMap::new(),
            chosen: None,
            from: Some(from),
            is_reading: false,
            follow: false,
            list_follows: false,
            only_pages: false,
            panel: ListPanel::Waiting,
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
        let wanted = search.wanted();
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
                    Some((_, scene)) => PageText::read(&open.pdf, scene, version),
                    None => PageText::read(&open.pdf, &Scene::build(&open.pdf, *page, &self.engine.std_widths), version),
                };
                text.find(&wanted);
                search.texts.insert(*page, text);
            }
            // The first place after the page in view, without waiting for the rest.
            if search.from.is_some() && !search.texts[page].found.is_empty() {
                search.go_to((*page, 0));
            }
        }
        // It may be gone after a change of the page.
        let is_there = |(page, i): &(ObjectId, usize)| {
            pages.contains(page) && search.texts.get(page).is_some_and(|t| *i < t.found.len())
        };
        search.chosen = search.chosen.filter(is_there);
        let may_unfold = self.settings.search_opens_panel && !self.settings.panel_open;
        if may_unfold && search.chosen.is_some() && search.panel == ListPanel::Waiting {
            search.panel = ListPanel::Unfolded;
        }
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
        search.go_to(all[at]);
    }

    pub(super) fn has_found(&self) -> bool {
        !self.found_places().is_empty()
    }

    /// All places, each below the number of its page, or only the pages.
    fn found_rows(&self) -> Vec<Row> {
        let (Some(search), Some(open)) = (&self.search, &self.open) else { return vec![] };
        let mut rows = vec![];
        for (i, page) in open.pdf.pages().iter().enumerate() {
            let count = search.texts.get(page).map_or(0, |t| t.found.len());
            if count > 0 && search.only_pages {
                rows.push(Row::Sum { page: *page, number: i + 1, count });
            } else if count > 0 {
                rows.push(Row::Page(i + 1));
                rows.extend((0..count).map(|place| Row::Place(*page, place)));
            }
        }
        rows
    }

    /// The choice between all places and only the pages they are on.
    fn choose_rows(&mut self, ui: &mut Ui) {
        let Some(search) = &mut self.search else { return };
        let choice = ui.scope(|ui| {
            ui.set_width(ui.available_width() - BESIDE);
            theme::segments(ui, &["All places", "Only pages"], Some(usize::from(search.only_pages)))
        });
        if let Some(i) = choice.inner {
            search.only_pages = i == 1;
            search.list_follows = true;
        }
    }

    /// The list of all places, in the panel at the right. A click goes there.
    pub(super) fn found_list(&mut self, ui: &mut Ui) {
        self.choose_rows(ui);
        let rows = self.found_rows();
        let (Some(search), Some(open)) = (&mut self.search, &self.open) else { return };
        let chosen = search.chosen;
        let is_chosen = |row: &Row| match row {
            Row::Page(_) => false,
            Row::Place(page, i) => chosen == Some((*page, *i)),
            Row::Sum { page, .. } => chosen.is_some_and(|(chosen, _)| chosen == *page),
        };
        let chosen = rows.iter().position(is_chosen);
        let follow = search.list_follows;
        // Pages that are read later can still push it out of view.
        search.list_follows &= search.is_reading;
        let mut clicked = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        let list = ScrollArea::vertical().id_salt(("found", open.id)).auto_shrink(false);
        list.show_rows(ui, ROW, rows.len(), |ui, shown| {
            if let (true, Some(row)) = (follow, chosen) {
                // With the rows above and below.
                let y = ui.max_rect().top() + (row as f32 - shown.start as f32) * ROW;
                let area = Rect::from_x_y_ranges(ui.max_rect().x_range(), y - ROW..=y + 2.0 * ROW);
                ui.scroll_to_rect_animation(area, None, ScrollAnimation::none());
                ui.ctx().request_repaint();
            }
            for i in shown {
                match rows[i] {
                    Row::Page(number) => page_row(ui, number),
                    Row::Place(page, place) => {
                        let text = &search.texts[&page];
                        if place_row(ui, &text.row(&text.found[place], open.pdf.pages()), chosen == Some(i)) {
                            clicked = Some((page, place));
                        }
                    }
                    Row::Sum { page, number, count } => {
                        if sum_row(ui, number, count, chosen == Some(i)) {
                            clicked = Some((page, 0));
                        }
                    }
                }
            }
        });
        if let Some(place) = clicked {
            search.go_to(place);
        }
    }

    /// Unfold the panel at the right, where the list is while nothing is selected.
    fn open_found_list(&mut self) {
        self.finish_edits();
        self.selected = None;
        if let Some(search) = &mut self.search {
            search.panel = ListPanel::Unfolded;
        }
    }

    /// Whether the panel at the right is unfolded until the search ends.
    pub(super) fn is_list_unfolded(&self) -> bool {
        self.search.as_ref().is_some_and(|s| s.panel == ListPanel::Unfolded)
    }

    /// From now on, only the user folds the panel at the right, until the next search.
    pub(super) fn leave_panel_alone(&mut self) {
        if let Some(search) = &mut self.search {
            search.panel = ListPanel::LeftAlone;
        }
    }

    /// Bring the chosen place into view again, after the pages got narrower.
    pub(super) fn follow_found(&mut self) {
        if let Some(search) = &mut self.search {
            search.follow = true;
        }
    }

    /// Mark all places on the visible pages, and bring the chosen one into view.
    pub(super) fn show_found(&mut self, ui: &Ui, visible: &[PlacedPage], places: &[PlacedPage]) {
        let (Some(search), Some(open)) = (&mut self.search, &self.open) else { return };
        let zoom = self.canvas.zoom;
        for PlacedPage { id, rect } in visible {
            let Some(text) = search.texts.get(id) else { continue };
            let to_view = open.pdf.page_box(*id).to_view();
            for (i, found) in text.found.iter().enumerate() {
                let is_chosen = search.chosen == Some((*id, i));
                let fill = if is_chosen { [255, 130, 0, 120] } else { [255, 214, 0, 110] };
                let fill = Color32::from_rgba_unmultiplied(fill[0], fill[1], fill[2], fill[3]);
                // Without a border, small text in yellow is easily overlooked.
                let border = if is_chosen {
                    Stroke::new(2.0, Color32::from_rgb(235, 90, 0))
                } else {
                    Stroke::new(1.0, Color32::from_rgb(224, 170, 0))
                };
                for quad in &found.quads {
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
        let quads = search.texts[&page].found[i].quads.iter();
        let points: Vec<Pos2> = quads.flat_map(|q| on_screen(&to_view, place.rect, zoom, q)).collect();
        let area = Rect::from_points(&points).expand2(vec2(30.0, 90.0));
        ui.scroll_to_rect_animation(area, None, ScrollAnimation::none());
        ui.ctx().request_repaint();
    }

    /// The field at the top of the pages. Only there while searching.
    pub(super) fn search_bar(&mut self) {
        // Set again by the field itself if it still has the focus.
        let typed = self.toolbar_typed.take_if(|t| t.is_place());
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
        let (mut step, mut close, mut open_list, mut entered) = (0, false, false, None);
        area.show(&self.ctx.clone(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if self.search_field(ui) {
                        step = if ui.input(|i| i.modifiers.shift) { -1 } else { 1 };
                    }
                    ui.add_space(4.0);
                    self.link_filter(ui);
                    ui.add_space(6.0);
                    entered = self.search_result(ui, &all, typed.as_ref());
                    if !self.is_panel_open() {
                        let list = ui.add_enabled(!all.is_empty(), theme::quiet("List"));
                        open_list = list.on_hover_text("List all places, or only the pages they are on").clicked();
                    }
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
        } else if open_list {
            self.open_found_list();
        } else if step != 0 {
            self.next_place(step);
        } else if let (Some(i), Some(search)) = (entered, &mut self.search) {
            search.go_to(all[i]);
        }
    }

    /// Returns true after Enter.
    fn search_field(&mut self, ui: &mut Ui) -> bool {
        let Some(search) = &mut self.search else { return false };
        // Taken away, or the field would lose the keyboard.
        let enter = search.is_typing
            && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Enter));
        let hint = if search.only_links { "Find in links" } else { "Find in this file" };
        let field = TextEdit::singleline(&mut search.query).hint_text(hint).desired_width(FIELD_WIDTH);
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
            self.find_again();
        }
        if starts_typing {
            // The keys are for this field now.
            self.finish_edits();
            self.sidebar.leave();
        }
        enter
    }

    /// Something else is searched for now.
    fn find_again(&mut self) {
        let Some(search) = &mut self.search else { return };
        let wanted = search.wanted();
        search.texts.values_mut().for_each(|t| t.find(&wanted));
        // From where the user is, and not from the last place on.
        (search.chosen, search.from) = (None, (!wanted.is_nothing()).then_some(self.canvas.current));
        // The panel shows what is found instead.
        self.selected = None;
        self.ctx.request_repaint();
    }

    /// The choice between everything and only the links.
    fn link_filter(&mut self, ui: &mut Ui) {
        let Some(search) = &mut self.search else { return };
        let is_on = search.only_links;
        let button = theme::quiet(theme::sketch(Sketch::Link)).selected(is_on).frame_when_inactive(is_on);
        let tip = if is_on { "Find all text again" } else { "Find only links, by their text or address" };
        if theme::icon_only(ui, true, button, "Only links").on_hover_text(tip).clicked() {
            // The next keys are for the field.
            (search.only_links, search.takes_focus) = (!is_on, true);
            self.finish_edits();
            self.find_again();
        }
    }

    /// "3 of 12", where the 3 can be typed. Returns the index of the place that was typed.
    fn search_result(&mut self, ui: &mut Ui, all: &[(ObjectId, usize)], typed: Option<&Typed>) -> Option<usize> {
        let search = self.search.as_ref()?;
        let more = if search.is_reading { "…" } else { "" };
        let text = match all.len() {
            _ if search.wanted().is_nothing() => String::new(),
            0 if search.is_reading => "Searching…".into(),
            0 if search.query.trim().is_empty() => "No links".into(),
            0 => "Not found".into(),
            count => format!("of {count}{more}"),
        };
        let chosen = search.chosen.and_then(|c| all.iter().position(|p| *p == c));
        let color = if text == "Not found" { theme::palette(ui).danger } else { theme::palette(ui).weak };
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        let result = ui.allocate_ui_with_layout(vec2(RESULT_WIDTH, theme::HEIGHT), layout, |ui| {
            ui.set_min_width(RESULT_WIDTH);
            if all.is_empty() || text.is_empty() {
                ui.label(RichText::new(text).color(color));
                return None;
            }
            let entered = self.place_number(ui, chosen, all.len(), typed);
            ui.add_space(4.0);
            let label = ui.label(RichText::new(&text).color(color));
            if let Some(i) = chosen {
                // Screen readers get both numbers together.
                label.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{} {text}", i + 1)));
            }
            entered
        });
        result.inner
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
        let lines = vec![(Affine::IDENTITY, 0.0, 1.0); 2];
        let mut text = PageText { version: 0, letters: vec![], lines, links: vec![], found: vec![] };
        let wanted = |query: &str| Wanted { letters: letters_of(query), only_links: false };
        for (line, word) in ["One  big", "House"].into_iter().enumerate() {
            for (i, c) in word.chars().enumerate() {
                text.add(c, Some(Place { line, x0: i as f64, x1: i as f64 + 1.0 }));
            }
            text.add(' ', None);
        }
        text.find(&wanted("BIG house"));
        assert_eq!(text.found.len(), 1);
        assert_eq!(text.row(&text.found[0], &[]), ["One ", "big House", " "]);
        assert_eq!(text.found[0].quads, [quad_of(&Affine::IDENTITY, 5.0, 0.0, 8.0, 1.0), quad_of(&Affine::IDENTITY, 0.0, 0.0, 5.0, 1.0)]);
        text.find(&wanted("o"));
        assert_eq!(text.found.len(), 2);
    }
}
