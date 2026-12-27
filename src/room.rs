//! Room for text that gets longer: what is below moves down, but only as far as
//! necessary. Larger gaps are used up first, and what does not fit on the page
//! any more goes to the next one.
//!
//! All positions are in the coordinates of the edited line: x along its
//! baseline, y upwards. "Below" therefore works for turned pages as well.

use crate::document::{Pdf, Resolve, num_of};
use crate::flow::piece;
use crate::geom::{Affine, Point, Quad, quad_center, quad_contains};
use crate::scene::{Bounds, Line, OpRef, Picture, Scene};
use lopdf::{Dictionary, Object};
use std::collections::VecDeque;
use std::rc::Rc;

/// Something on the page that moves as a whole.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Element {
    Line(usize),
    Picture(usize),
    Drawing(usize),
    /// A form with everything in it, by its stream.
    Form(usize),
    /// A link, form field or comment, by its place in the list of the page.
    Annotation(usize),
}

#[derive(Clone, Debug)]
struct Item {
    element: Element,
    area: Bounds,
}

/// Items that keep their places relative to each other: a paragraph with its
/// underlines, a row of a table, a picture with text on it.
struct Unit {
    items: Vec<Item>,
    area: Bounds,
}

/// What is below a text and may have to make room for it.
pub struct Room {
    /// From top to bottom.
    units: Vec<Unit>,
    /// Shapes the text is inside of. They stay as they are.
    around: Vec<Bounds>,
    /// The text before it was changed.
    text: Bounds,
    /// Extent of a line above and below its baseline.
    ascent: f64,
    descent: f64,
    /// Gaps never get smaller than this (or than they were).
    gap: f64,
    /// Nothing may move further down than this on the page …
    limit: f64,
    /// … and on the pages after it, where the text begins at `start`.
    next_limit: f64,
    start: f64,
    /// The next page, if it was made for text from this one.
    pub next: Option<Box<(Rc<Scene>, Room)>>,
}

/// Where an element goes: up by `up` (usually less than 0) and, if `sheet` is
/// not 0, to one of the following pages.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub element: Element,
    pub up: f64,
    pub sheet: usize,
}

/// A page that takes what does not fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sheet {
    /// Everything with its top here or below is on this page (or a later one).
    top: f64,
    /// How far it moves up from where it would be if the first page went on.
    pub lift: f64,
    /// The lowest point on the new page.
    bottom: f64,
    /// Space to what is still on the page before.
    pub gap: f64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub sheets: Vec<Sheet>,
    /// Text leaves a box or table lines that stay as they are.
    pub leaves_box: bool,
    ascent: f64,
}

/// Rounding must not decide which page something is on.
const TINY: f64 = 0.01;

impl Plan {
    /// The page an element with this top is on, and how far it moves up there.
    fn sheet_at(&self, top: f64) -> (usize, f64) {
        let at = self.sheets.iter().rposition(|s| top <= s.top + TINY);
        at.map_or((0, 0.0), |i| (i + 1, self.sheets[i].lift))
    }

    /// The same for a line of the edited text with this baseline.
    pub fn sheet_of(&self, baseline: f64) -> (usize, f64) {
        self.sheet_at(baseline + self.ascent)
    }

    /// Lines with this baseline or a lower one are on a sheet.
    pub fn highest_baseline(&self, sheet: &Sheet) -> f64 {
        sheet.top + TINY - self.ascent
    }
}

/// Part of the page height at its lower end where footers are.
const FOOTER_ZONE: f64 = 0.12;
/// Space above a footer, in parts of the font size.
const FOOTER_SPACE: f64 = 2.0;
/// Margin of a page without footer, about 2 cm on A4.
const MARGIN: f64 = 57.0;

fn overlap(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.1.min(b.1) - a.0.max(b.0)
}

fn share_x(a: &Bounds, b: &Bounds) -> bool {
    overlap((a.x0, a.x1), (b.x0, b.x1)) > 1.0
}

/// Side by side: more than a slight touch of tightly set lines.
fn share_y(a: &Bounds, b: &Bounds) -> bool {
    overlap((a.y0, a.y1), (b.y0, b.y1)) > 0.3 * (a.y1 - a.y0).min(b.y1 - b.y0)
}

fn union(areas: impl IntoIterator<Item = Bounds>) -> Bounds {
    let mut out = Bounds::EMPTY;
    areas.into_iter().for_each(|a| out.add(&a.corners()));
    out
}

fn is_empty(a: &Bounds) -> bool {
    a.x1 < a.x0
}

fn seen_from(inverse: &Affine, quad: &Quad) -> Bounds {
    let mut out = Bounds::EMPTY;
    out.add(&quad.map(|p| inverse.apply(p)));
    out
}

/// Ascent and descent of a line in points. Some fonts have absurd values.
fn heights(line: &Line) -> (f64, f64) {
    (line.ascent.clamp(0.6, 0.95) * line.size, line.descent.clamp(-0.3, -0.1) * line.size)
}

fn line_area(line: &Line, inverse: &Affine) -> Bounds {
    let (x0, x1) = line.extent(&(0..line.units.len()));
    let (ascent, descent) = heights(line);
    seen_from(inverse, &crate::geom::quad_of(&line.frame, x0, descent, x1, ascent))
}

/// The annotations of a page. Those in the list that have no place are `None`.
pub fn annotations(pdf: &Pdf, scene: &Scene) -> Vec<(Object, Option<Dictionary>)> {
    let Some(Object::Array(all)) = pdf.doc.look(pdf.page_dict(scene.page), b"Annots") else { return vec![] };
    let dict = |o: &Object| pdf.doc.deref(o).as_dict().ok().cloned();
    all.iter().map(|o| (o.clone(), dict(o).filter(|d| !d.get(b"Subtype").is_ok_and(is_popup)))).collect()
}

fn is_popup(subtype: &Object) -> bool {
    subtype.as_name().is_ok_and(|n| n == b"Popup")
}

/// A page and what is known about it, seen from the edited line.
struct Page<'a> {
    scene: &'a Scene,
    inverse: Affine,
    /// The edges of the page.
    edges: Bounds,
    items: Vec<Item>,
}

impl<'a> Page<'a> {
    fn new(pdf: &Pdf, scene: &'a Scene, frame: &Affine, edited: Option<usize>) -> Option<Self> {
        let inverse = frame.invert()?;
        let b = &scene.page_box;
        let edges = seen_from(&inverse, &Bounds { x0: b.x0, y0: b.y0, x1: b.x1, y1: b.y1 }.corners());
        let mut page = Page { scene, inverse, edges, items: vec![] };
        page.collect(pdf, edited);
        Some(page)
    }

    fn height(&self) -> f64 {
        self.edges.y1 - self.edges.y0
    }

    fn collect(&mut self, pdf: &Pdf, edited: Option<usize>) {
        let scene = self.scene;
        let mut found: Vec<(usize, Item)> = vec![];
        let mut add = |stream, element, area| found.push((stream, Item { element, area }));
        for (i, l) in scene.lines.iter().enumerate() {
            add(scene.runs[l.runs[0]].stream, Element::Line(i), line_area(l, &self.inverse));
        }
        // A scan stays where it is, and so does what hides the old letters there.
        let quad = |p: &Picture| crate::geom::quad_of(&p.matrix, 0.0, 0.0, 1.0, 1.0);
        let patched: Vec<Point> = scene.pictures.iter().filter(|p| p.is_patch).map(|p| quad_center(&quad(p))).collect();
        for (i, p) in scene.pictures.iter().enumerate() {
            let quad = quad(p);
            if p.is_patch || patched.iter().any(|at| quad_contains(&quad, *at, 0.0)) {
                continue;
            }
            add(p.stream, Element::Picture(i), seen_from(&self.inverse, &quad));
        }
        for (i, d) in scene.drawings.iter().enumerate().filter(|(_, d)| d.is_visible()) {
            add(d.stream, Element::Drawing(i), seen_from(&self.inverse, &d.area.corners()));
        }

        // A form usually is a logo or the like and moves as a whole. But some
        // programs put the text of the whole page into one.
        let count = scene.streams.len();
        let (mut area, mut lines) = (vec![Bounds::EMPTY; count], vec![0; count]);
        for (stream, item) in &found {
            area[*stream].add(&item.area.corners());
            lines[*stream] += matches!(item.element, Element::Line(_)) as usize;
        }
        for s in (1..count).rev() {
            let Some(OpRef { stream: parent, .. }) = scene.streams[s].parent else { continue };
            if !is_empty(&area[s]) {
                let corners = area[s].corners();
                area[parent].add(&corners);
            }
            lines[parent] += lines[s];
        }
        let mut open = vec![false; count];
        let mut at = edited.map(|l| scene.runs[scene.lines[l].runs[0]].stream);
        while let Some(s) = at {
            open[s] = true;
            at = scene.streams[s].parent.map(|p| p.stream);
        }
        open[0] = true;
        for s in 1..count {
            let parent = scene.streams[s].parent.map_or(0, |p| p.stream);
            open[s] |= open[parent] && lines[s] > 3 && area[s].y1 - area[s].y0 > 0.25 * self.height();
            if open[parent] && !open[s] {
                let visible = seen_from(&self.inverse, &scene.streams[s].area.corners());
                let area = if is_empty(&area[s]) { visible } else { area[s] };
                self.items.push(Item { element: Element::Form(s), area });
            }
        }
        self.items.extend(found.into_iter().filter(|(s, _)| open[*s]).map(|(_, item)| item));
        for (i, (_, dict)) in annotations(pdf, scene).iter().enumerate() {
            let rect = dict.as_ref().and_then(|d| pdf.doc.look(d, b"Rect")).and_then(|r| r.as_array().ok());
            let Some(rect) = rect else { continue };
            let n: Vec<f64> = rect.iter().filter_map(|o| num_of(Some(pdf.doc.deref(o)))).collect();
            let [x0, y0, x1, y1] = n[..] else { continue };
            let area = seen_from(&self.inverse, &Bounds { x0, y0, x1, y1 }.corners());
            self.items.push(Item { element: Element::Annotation(i), area });
        }
    }

    /// Whether most of the text has the direction of the edited line.
    fn is_usual_direction(&self) -> bool {
        let same = |l: &&Line| {
            let (x, y) = self.inverse.apply_vec((l.frame.a, l.frame.b));
            x > 0.999 && y.abs() < 0.01
        };
        2 * self.scene.lines.iter().filter(same).count() >= self.scene.lines.len()
    }

    /// Take out what stays at the lower end of the page: page numbers and other
    /// footers. Returns the upper end of that. `near` are other pages.
    fn take_footer(&mut self, near: &[Rc<Scene>], size: f64) -> Option<f64> {
        let (low, height) = (self.edges.y0, self.height());
        let zone = low + FOOTER_ZONE * height;
        let is_footer = |item: &&Item| {
            let Element::Line(i) = item.element else { return false };
            let l = &self.scene.lines[i];
            let text = self.scene.text(i, 0..l.units.len());
            // Apart from the text above, and very low or in small print.
            let above = self.items.iter().filter(|o| matches!(o.element, Element::Line(_)) && o.area.y0 > item.area.y1 - 1.0);
            let space = above.map(|o| o.area.y0 - item.area.y1).fold(f64::MAX, f64::min);
            let small = l.size < 0.9 * size || item.area.y1 < low + 0.065 * height;
            let is_footer = is_page_number(&text) || is_repeated(l, &text, near) || small && space > 1.2 * size;
            // Not the end of a paragraph that begins further up.
            let inside = |l: &usize| line_area(&self.scene.lines[*l], &self.inverse).y1 < zone;
            is_footer && piece(self.scene, i).iter().all(inside)
        };
        // From the top, because looking at a paragraph takes long on a full page.
        let mut low_lines: Vec<&Item> = self.items.iter().filter(|i| i.area.y1 < zone).collect();
        low_lines.sort_by(|a, b| b.area.y1.total_cmp(&a.area.y1));
        let mut top = low_lines.into_iter().find(is_footer).map(|i| i.area.y1);
        // The line above a footer belongs to it.
        if let Some(t) = &mut top {
            for item in &self.items {
                let a = &item.area;
                if matches!(item.element, Element::Drawing(_)) && a.y1 - a.y0 < 3.0 && (*t..*t + 1.2 * size).contains(&a.y0) {
                    *t = t.max(a.y1);
                }
            }
        }
        self.items.retain(|i| i.area.y0 > low + 1.0 && top.is_none_or(|t| i.area.y1 > t + TINY));
        top
    }

    /// Where text ends on this page and where it starts on the next one.
    fn margins(&self) -> (f64, f64) {
        let scale = (self.height() / 842.0).min(1.0);
        let highest = self.items.iter().map(|i| i.area.y1).filter(|y| *y < self.edges.y1).fold(f64::MIN, f64::max);
        let top = (self.edges.y1 - highest).clamp(50.0 * scale, 85.0 * scale);
        (self.edges.y0 + MARGIN * scale, self.edges.y1 - top)
    }
}

/// "7", "– 7 –", "Page 7 of 9", "7/9" and the like.
fn is_page_number(text: &str) -> bool {
    let words = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let (numbers, others): (Vec<&str>, Vec<&str>) = words.partition(|w| w.chars().all(|c| c.is_ascii_digit()));
    let known = ["page", "seite", "of", "von", "p", "s"];
    (1..=2).contains(&numbers.len())
        && numbers.iter().all(|n| n.len() <= 4)
        && others.iter().all(|w| known.contains(&&w.to_lowercase()[..]))
}

/// Whether another page has the same line in the same place, except for numbers.
fn is_repeated(line: &Line, text: &str, near: &[Rc<Scene>]) -> bool {
    let plain = |s: &str| s.chars().filter(|c| !c.is_ascii_digit() && !c.is_whitespace()).collect::<String>();
    let text = plain(text);
    near.iter().any(|s| {
        s.lines.iter().enumerate().any(|(i, l)| {
            (l.frame.f - line.frame.f).abs() < 1.0
                && (l.frame.e - line.frame.e).abs() < 3.0 * line.size
                && plain(&s.text(i, 0..l.units.len())) == text
        })
    })
}

/// Join groups of items that are on top of each other or side by side.
fn units(groups: Vec<Vec<Item>>) -> Vec<Unit> {
    let unit = |items: Vec<Item>| (union(items.iter().map(|i| i.area)), VecDeque::from(items));
    let mut rest: Vec<(Bounds, VecDeque<Item>)> = groups.into_iter().map(unit).collect();
    rest.sort_by(|a, b| b.0.y1.total_cmp(&a.0.y1));
    let mut out: Vec<(Bounds, VecDeque<Item>)> = vec![];
    for (mut area, mut items) in rest {
        // Joining makes a unit larger, so it may now reach others.
        while let Some(i) = out.iter().rposition(|o| share_y(&o.0, &area)) {
            let (other, mut behind) = out.remove(i);
            // The shorter list moves: a drawing can have thousands of parts.
            if items.len() < behind.len() {
                items.into_iter().rev().for_each(|i| behind.push_front(i));
                items = behind;
            } else {
                items.append(&mut behind);
            }
            area = union([area, other]);
        }
        out.push((area, items));
    }
    out.sort_by(|a, b| b.0.y1.total_cmp(&a.0.y1));
    out.into_iter().map(|(area, items)| Unit { area, items: items.into() }).collect()
}

impl Room {
    /// What is around some lines that belong together. `near` are neighboring pages, and
    /// `after` the pages that were made for text from this one, with the space
    /// between the parts. `None` if nothing may move because of this text.
    pub fn new(pdf: &Pdf, scene: &Scene, text_lines: &[usize], near: &[Rc<Scene>], after: &[(Rc<Scene>, f64)]) -> Option<Room> {
        let first = &scene.lines[text_lines[0]];
        let frame = first.frame;
        if frame.a.abs().min(frame.b.abs()) > 1e-3 {
            return None;
        }
        let size = first.size;
        let mut page = Page::new(pdf, scene, &frame, Some(text_lines[0]))?;
        if !page.is_usual_direction() {
            return None;
        }
        let (margin, start) = page.margins();
        let text = union(text_lines.iter().map(|l| line_area(&scene.lines[*l], &page.inverse)));
        let footer = page.take_footer(near, size);
        let is_flow = |i: &Item| matches!(i.element, Element::Line(l) if text_lines.contains(&l));
        if !page.items.iter().any(is_flow) {
            // The footer itself is edited.
            return None;
        }
        let (ascent, descent) = heights(first);
        let baseline = text.y0 - descent;

        // Unclear lines of a scan are still a part of the picture. What moves down would
        // be on top of them, such as in a table with numbers that were not recognized.
        let stays_below = |l: &Line| {
            let y = page.inverse.apply((l.frame.e, l.frame.f)).1;
            y < baseline - 0.4 * size && y > page.edges.y0 + FOOTER_ZONE * page.height()
        };
        if scene.pictures.iter().any(|p| p.is_patch) && scene.scanned_lines.iter().any(stays_below) {
            return None;
        }

        let is_background = |a: &Bounds| {
            a.y1 - a.y0 > 0.8 * page.height() && a.x1 - a.x0 > 0.8 * (page.edges.x1 - page.edges.x0)
        };
        let is_drawing = |i: &&Item| matches!(i.element, Element::Drawing(d) if !scene.drawings[d].is_white);
        let around = page.items.iter().filter(is_drawing).map(|i| i.area);
        let around = around.filter(|a| a.y1 > baseline && a.y0 < text.y0 && !is_background(a)).collect();

        // Lines of a paragraph stay together. One that begins next to the edited
        // text, like another cell of the same table row, is not below it.
        let is_below = |i: &Item| match i.element {
            Element::Line(l) => page.inverse.apply((scene.lines[l].frame.e, scene.lines[l].frame.f)).1 < baseline - 0.4 * size,
            _ => i.area.y1 <= baseline - 0.25 * size,
        };
        let mut groups: Vec<Vec<Item>> = vec![];
        let mut seen = vec![false; scene.lines.len()];
        // Lines beside the text (left, right), and how many are in long paragraphs.
        let mut beside = [(0, 0); 2];
        for item in page.items.iter().filter(|i| is_below(i)) {
            let Element::Line(l) = item.element else {
                groups.push(vec![item.clone()]);
                continue;
            };
            if seen[l] {
                continue;
            }
            let lines: Vec<usize> = piece(scene, l).into_iter().filter(|l| !text_lines.contains(l)).collect();
            let of_paragraph = |i: &&Item| matches!(i.element, Element::Line(l) if lines.contains(&l));
            let group: Vec<Item> = page.items.iter().filter(of_paragraph).cloned().collect();
            lines.iter().for_each(|l| seen[*l] = true);
            seen[l] = true;
            if let Some(side) = side_of(&union(group.iter().map(|i| i.area)), &text) {
                beside[side].0 += lines.len();
                beside[side].1 += if lines.len() > 2 { lines.len() } else { 0 };
            }
            if group.iter().all(is_below) {
                groups.push(group);
            }
        }
        // Long paragraphs beside the text are a column of its own, not cells.
        let is_column = beside.map(|(all, long)| all > 2 && 2 * long >= all);
        groups.retain(|g| side_of(&union(g.iter().map(|i| i.area)), &text).is_none_or(|side| !is_column[side]));

        let units = units(groups);
        let lowest = units.iter().map(|u| u.area.y0).fold(text.y0, f64::min);
        let limit = footer.map_or(margin, |f| f + FOOTER_SPACE * size).min(lowest);
        let mut room = Room {
            units,
            around,
            text,
            ascent,
            descent,
            gap: 2.0 * size,
            limit: footer.map_or(limit, |f| limit.max(f + 0.2 * size)).max(page.edges.y0),
            next_limit: margin,
            start,
            next: None,
        };
        room.next = room.continued(pdf, &frame, size, after);
        Some(room)
    }

    /// The same for the pages that already have text from this one.
    fn continued(&self, pdf: &Pdf, frame: &Affine, size: f64, after: &[(Rc<Scene>, f64)]) -> Option<Box<(Rc<Scene>, Room)>> {
        let ((scene, gap), after) = after.split_first()?;
        let mut page = Page::new(pdf, scene, frame, None)?;
        let footer = page.take_footer(&[], size);
        let mut groups: Vec<Vec<Item>> = vec![];
        let mut seen = vec![false; scene.lines.len()];
        for item in &page.items {
            let Element::Line(l) = item.element else {
                groups.push(vec![item.clone()]);
                continue;
            };
            if !seen[l] {
                let lines = piece(scene, l);
                let of_paragraph = |i: &&Item| matches!(i.element, Element::Line(l) if lines.contains(&l));
                groups.push(page.items.iter().filter(of_paragraph).cloned().collect());
                lines.iter().for_each(|l| seen[*l] = true);
                seen[l] = true;
            }
        }
        let units = units(groups);
        let area = union(units.iter().map(|u| u.area));
        let highest = if units.is_empty() { self.start } else { area.y1 };
        let limit = footer.map_or(self.next_limit, |f| f + FOOTER_SPACE * size).min(if units.is_empty() { f64::MAX } else { area.y0 });
        let text = Bounds { x0: f64::MIN, x1: f64::MAX, y0: highest + gap, y1: highest + gap };
        let mut room = Room { units, around: vec![], text, limit: limit.max(page.edges.y0), next: None, ..*self };
        room.next = room.continued(pdf, frame, size, after);
        Some(Box::new((scene.clone(), room)))
    }

    /// Make room for text whose lines now have these baselines, and which is as
    /// wide as `x`.
    pub fn plan(&self, baselines: &[f64], x: (f64, f64)) -> Plan {
        let lowest = baselines.iter().copied().fold(f64::MAX, f64::min) + self.descent;
        if baselines.is_empty() || lowest > self.text.y0 - TINY {
            return Plan::default();
        }
        let rows: Vec<Bounds> = baselines
            .iter()
            .map(|y| Bounds { x0: x.0, x1: x.1, y0: y + self.descent, y1: y + self.ascent })
            .collect();
        self.settle(&rows, lowest)
    }

    /// Make room for the last sheet of the page before, on top of this one.
    pub fn plan_below(&self, sheet: &Sheet) -> Plan {
        self.settle(&[], sheet.bottom)
    }

    fn settle(&self, rows: &[Bounds], lowest: f64) -> Plan {
        let text = union(rows.iter().copied().chain([self.text]));
        let mut downs: Vec<f64> = vec![];
        for (i, u) in self.units.iter().enumerate() {
            // (lower edge before, lower edge now) of everything above.
            let above = self.units[..i].iter().zip(&downs).filter(|(o, _)| share_x(&o.area, &u.area));
            let above = above.map(|(o, down)| (o.area.y0, o.area.y0 - down));
            let above = above.chain(share_x(&text, &u.area).then_some((self.text.y0, lowest)));
            let down = above.map(|(before, now)| {
                let gap = (before - u.area.y1).min(self.gap);
                u.area.y1 - (now - gap)
            });
            let down = down.fold(0.0, f64::max);
            downs.push(if down < TINY { 0.0 } else { down });
        }
        let moved: Vec<(&Unit, f64)> = self.units.iter().zip(downs).filter(|(_, d)| *d > 0.0).collect();
        let leaves = |a: &Bounds| {
            let near = Bounds { x0: a.x0 - 10.0, x1: a.x1 + 10.0, ..*a };
            share_x(&near, &text) && lowest < a.y0
                || moved.iter().any(|(u, d)| share_x(&near, &u.area) && u.area.y0 >= a.y0 && u.area.y0 - d < a.y0)
        };
        let leaves_box = self.around.iter().any(leaves);
        let down = |a: &Bounds, d: f64| Bounds { y0: a.y0 - d, y1: a.y1 - d, ..*a };
        let items = || moved.iter().flat_map(|(u, d)| u.items.iter().map(move |i| (i, *d)));
        let atoms: Vec<Bounds> = rows.iter().copied().chain(items().map(|(i, d)| down(&i.area, d))).collect();
        let mut plan = Plan { sheets: self.cut(atoms), leaves_box, ascent: self.ascent, steps: vec![] };
        plan.steps = items()
            .map(|(i, d)| {
                let (sheet, lift) = plan.sheet_at(i.area.y1 - d);
                Step { element: i.element, up: lift - d, sheet }
            })
            .collect();
        plan
    }

    /// Distribute what is too low over the following pages.
    fn cut(&self, mut rest: Vec<Bounds>) -> Vec<Sheet> {
        let mut sheets: Vec<Sheet> = vec![];
        let mut limit = self.limit;
        loop {
            // Something higher than a page stays at the top of its own.
            let top = sheets.last().map_or(f64::MAX, |s: &Sheet| s.top - TINY);
            let too_low = rest.iter().filter(|a| a.y0 < limit - 0.5 && a.y1 < top);
            let Some(mut cut) = too_low.map(|a| a.y1).reduce(f64::max) else { break };
            // Not through the middle of a line or a picture.
            let through = |a: &&Bounds, cut: f64| {
                a.y1 > cut + TINY && a.y1 < top && cut - a.y0 > 0.3 * (a.y1 - a.y0)
            };
            while let Some(a) = rest.iter().find(|a| through(a, cut)) {
                cut = a.y1;
            }
            let (moved, kept): (Vec<_>, Vec<_>) = rest.into_iter().partition(|a| a.y1 <= cut + TINY);
            let above = kept.iter().map(|a| a.y0).reduce(f64::min);
            let lift = self.start - cut;
            if let Some(s) = sheets.last_mut() {
                s.bottom = above.unwrap_or(s.top) + s.lift;
            }
            let gap = above.map_or(0.5 * self.gap, |y| (y - cut).clamp(-0.2 * self.gap, self.gap));
            let bottom = moved.iter().map(|a| a.y0).fold(f64::MAX, f64::min) + lift;
            sheets.push(Sheet { top: cut, lift, bottom, gap });
            limit = self.next_limit - lift;
            rest = moved;
        }
        sheets
    }
}

/// 0: to the left of the text, 1: to the right of it.
fn side_of(area: &Bounds, text: &Bounds) -> Option<usize> {
    if share_x(area, text) { None } else { Some((area.x0 > text.x0) as usize) }
}
