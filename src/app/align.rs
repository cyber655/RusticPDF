//! New and moved text, and the sides of text boxes, line up with the text of the
//! page. There are only a few places for that: where most of the text starts and
//! where it ends. All positions are as displayed: from the top left, y down.

use super::canvas::{PlacedPage, view_to_screen};
use super::text_box::Side;
use super::{ACCENT, App};
use crate::edit::NewText;
use crate::geom::{Affine, Point};
use crate::scene::{Scene, Selection};
use eframe::egui::{Pos2, Rect, Shape, Stroke, Ui};
use lopdf::ObjectId;
use std::ops::Range;
use std::rc::Rc;

/// Text this close (screen points) to a place where it lines up goes there.
const REACH: f64 = 6.0;
/// Left edges closer than this (PDF points) are the same.
const SAME: f64 = 0.5;
/// Two lines closer than this (PDF points) would only be confusing.
const APART: f64 = 10.0;
/// A second left edge needs at least this part of the letters of the first one.
const SECOND: f64 = 1.0 / 3.0;
/// Text that takes up less of the width of a page does not show where lines end.
const WIDE: f64 = 1.0 / 3.0;
/// With fewer letters, such as only the number of the page, the page before says
/// better where text belongs.
const ENOUGH: usize = 200;

/// What text can line up with.
pub(super) struct Model {
    edges: Edges,
    last: Option<LastText>,
}

/// Where most of the text of a page starts, in one or two places, and where it ends.
#[derive(Default)]
pub(super) struct Edges {
    lefts: Vec<f64>,
    right: Option<f64>,
    letters: usize,
}

/// Lines that start in the same place.
struct Column {
    left: f64,
    letters: usize,
}

/// The text that was put on the page last. What somebody added comes after
/// everything that was there before.
struct LastText {
    /// Start of its first baseline.
    at: Point,
    /// More text that looks like it.
    look: NewText,
}

/// Where text ends up, and what it lines up with there.
#[derive(Clone, Copy)]
pub(super) struct Aligned {
    pub at: Point,
    has_left: bool,
    /// The right edge, if that is lined up.
    right: Option<f64>,
    /// In the place of the last text of the page before.
    is_last: bool,
}

/// Start of the baseline of some text, unless it is turned.
fn start_of(scene: &Scene, sel: &Selection) -> Option<Point> {
    let (line, units) = scene.parts(sel).into_iter().next()?;
    let line = &scene.lines[line];
    let first = line.units[units].iter().find(|u| !u.is_space())?;
    let to_view = line.frame.then(&scene.page_box.to_view());
    let (dx, dy) = to_view.apply_vec((1.0, 0.0));
    (dx > 0.0 && dy.abs() < 1e-3 * dx).then(|| to_view.apply((first.x0, 0.0)))
}

/// Left and right end of the letters in a part of a line. Spaces around them do
/// not count. Nothing for turned text.
fn ends_of(scene: &Scene, line: usize, units: &Range<usize>) -> Option<(f64, f64)> {
    let l = &scene.lines[line];
    let first = units.clone().find(|u| !l.units[*u].is_space())?;
    let last = units.clone().rfind(|u| !l.units[*u].is_space())?;
    let letters = first..last + 1;
    let (from, to) = l.extent(&letters);
    let (left, _) = start_of(scene, &Selection::Text { line, units: letters })?;
    Some((left, left + to - from))
}

/// Right edges of selected text: of its letters, and of its box if that has a
/// chosen width.
fn own_rights(scene: &Scene, sel: &Selection) -> Vec<f64> {
    let parts = scene.parts(sel);
    let ends: Vec<(f64, f64)> = parts.iter().filter_map(|(line, units)| ends_of(scene, *line, units)).collect();
    let left = ends.iter().map(|e| e.0).reduce(f64::min);
    let right = ends.iter().map(|e| e.1).reduce(f64::max);
    let width = parts.first().filter(|_| matches!(sel, Selection::Paragraph(_))).and_then(|(l, _)| scene.box_width(*l));
    right.into_iter().chain(left.zip(width).map(|(left, width)| left + width)).collect()
}

fn closest(places: &[f64], x: f64, reach: f64) -> Option<f64> {
    let near = places.iter().copied().filter(|p| (p - x).abs() <= reach);
    near.min_by(|a, b| (a - x).abs().total_cmp(&(b - x).abs()))
}

impl Edges {
    /// Those of all lines but some.
    fn of(scene: &Scene, without: &[usize]) -> Edges {
        let mut lines: Vec<Column> = vec![];
        let mut end = f64::MIN;
        for i in (0..scene.lines.len()).filter(|i| !without.contains(i)) {
            let units = &scene.lines[i].units;
            let Some((left, right)) = ends_of(scene, i, &(0..units.len())) else { continue };
            end = end.max(right);
            lines.push(Column { left, letters: units.iter().filter(|u| !u.is_space()).count() });
        }
        lines.sort_by(|a, b| a.left.total_cmp(&b.left));
        let columns = lines.chunk_by(|a, b| b.left - a.left < SAME).filter_map(|same| {
            let longest = same.iter().max_by_key(|l| l.letters)?;
            Some(Column { left: longest.left, letters: same.iter().map(|l| l.letters).sum() })
        });
        let columns: Vec<Column> = columns.collect();
        let Some(first) = columns.iter().max_by_key(|c| c.letters) else { return Edges::default() };
        let is_second = |c: &&Column| {
            (c.left - first.left).abs() >= APART && c.letters as f64 >= SECOND * first.letters as f64
        };
        let second = columns.iter().filter(is_second).max_by_key(|c| c.letters);
        let left = second.map_or(first.left, |s| s.left.min(first.left));
        let width = scene.page_box.size().0;
        Edges {
            lefts: [Some(first), second].into_iter().flatten().map(|c| c.left).collect(),
            // Or as far from the edge of the page as the text is on the left.
            right: Some(if end - left >= WIDE * width { end } else { width - left }),
            letters: lines.iter().map(|l| l.letters).sum(),
        }
    }

    /// Where the side of a box goes that is pulled to `x`.
    pub fn closest(&self, side: Side, x: f64, zoom: f32) -> Option<f64> {
        let places = if side == Side::Left { &self.lefts[..] } else { self.right.as_slice() };
        closest(places, x, REACH / zoom as f64)
    }
}

/// A line through the page where something lines up.
pub(super) fn paint_edge(ui: &Ui, page: Rect, x: f64, zoom: f32) {
    let x = page.left() + x as f32 * zoom;
    let ends = [Pos2::new(x, page.top()), Pos2::new(x, page.bottom())];
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(page));
    painter.extend(Shape::dashed_line(&ends, Stroke::new(1.0, ACCENT.gamma_multiply(0.8)), 5.0, 4.0));
}

impl LastText {
    fn of(scene: &Scene) -> Option<LastText> {
        let start = |line: usize| start_of(scene, &Selection::Text { line, units: 0..scene.lines[line].units.len() });
        let lines = (0..scene.lines.len()).filter(|i| start(*i).is_some());
        let last = lines.max_by_key(|i| scene.lines[*i].runs.iter().max())?;
        let at = start_of(scene, &Selection::Paragraph(scene.paragraph(last)))?;
        Some(LastText { at, look: NewText::like_line(scene, last, at) })
    }
}

impl Model {
    /// `rights` are the right edges of the text, which count if the left one
    /// does not line up.
    fn align(&self, at: Point, rights: &[f64], zoom: f32) -> Aligned {
        let reach = REACH / zoom as f64;
        // A single place is harder to find than a line.
        let is_near = |a: f64, b: f64| (a - b).abs() <= 2.0 * reach;
        if let Some(last) = self.last.as_ref().filter(|l| is_near(l.at.0, at.0) && is_near(l.at.1, at.1)) {
            return Aligned { at: last.at, has_left: true, right: None, is_last: true };
        }
        let left = closest(&self.edges.lefts, at.0, reach);
        // With the left edge in place, the right one can only happen to fit.
        let (moved, reach_right) = left.map_or((0.0, reach), |x| (x - at.0, SAME));
        let goal = self.edges.right.as_slice();
        let fits = rights.iter().filter_map(|r| Some((r + moved, closest(goal, r + moved, reach_right)?)));
        let right = fits.min_by(|a, b| (a.0 - a.1).abs().total_cmp(&(b.0 - b.1).abs()));
        let x = left.or(right.map(|(from, to)| at.0 + to - from)).unwrap_or(at.0);
        Aligned { at: (x, at.1), has_left: left.is_some(), right: right.map(|(_, to)| to), is_last: false }
    }

    /// Line up new text. In the place of the last text it also looks like that.
    pub fn align_new(&self, text: &mut NewText, zoom: f32) -> Aligned {
        let aligned = self.align(text.at, &[], zoom);
        if let Some(last) = self.last.as_ref().filter(|_| aligned.is_last) {
            *text = last.look.clone();
        }
        text.at = aligned.at;
        aligned
    }
}

impl Aligned {
    /// Lines through the page where the text lines up.
    pub fn paint(&self, ui: &Ui, page: PlacedPage, zoom: f32) {
        let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(page.rect));
        let (at, stroke) = (view_to_screen(page.rect, zoom, self.at), Stroke::new(1.0, ACCENT.gamma_multiply(0.8)));
        let dashed = |ends: [Pos2; 2]| painter.extend(Shape::dashed_line(&ends, stroke, 5.0, 4.0));
        for x in self.has_left.then_some(self.at.0).into_iter().chain(self.right) {
            paint_edge(ui, page.rect, x, zoom);
        }
        if self.is_last {
            dashed([Pos2::new(page.rect.left(), at.y), Pos2::new(page.rect.right(), at.y)]);
        }
    }
}

impl App {
    /// The page in front of another one.
    pub(super) fn scene_before(&mut self, page: ObjectId) -> Option<Rc<Scene>> {
        let pages = self.open.as_ref()?.pdf.pages();
        let index = pages.iter().position(|p| *p == page)?.checked_sub(1)?;
        let before = pages[index];
        self.scene(before)
    }

    /// What text on a page can line up with, which has some lines of its own there.
    pub(super) fn model_for(&mut self, page: ObjectId, scene: &Scene, own: &[usize]) -> Model {
        let last = self.scene_before(page).and_then(|before| LastText::of(&before));
        Model { edges: self.edges_for(page, scene, own), last }
    }

    /// Where the sides of text on a page can go: to the edges of the other text
    /// there. If there is hardly any, those of the page before count.
    pub(super) fn edges_for(&mut self, page: ObjectId, scene: &Scene, own: &[usize]) -> Edges {
        let here = Edges::of(scene, own);
        if here.letters >= ENOUGH {
            return here;
        }
        let before = self.scene_before(page).map(|before| Edges::of(&before, &[]));
        before.filter(|b| b.letters > here.letters).unwrap_or(here)
    }

    /// Line up the selected text, which is being moved by `total` (page space).
    /// Returns how far it goes instead.
    pub(super) fn align_moved(&mut self, total: Point) -> Point {
        self.canvas.aligned = None;
        let Some(selected) = self.selected.clone().filter(|s| s.sel.is_text()) else { return total };
        let Some(scene) = self.selection_scene() else { return total };
        let Some(start) = start_of(&scene, &selected.sel) else { return total };
        let own: Vec<usize> = scene.parts(&selected.sel).into_iter().map(|(line, _)| line).collect();
        let model = self.model_for(selected.page, &scene, &own);
        let to_view = scene.page_box.to_view();
        let (dx, dy) = to_view.apply_vec(total);
        let at = (start.0 + dx, start.1 + dy);
        let rights: Vec<f64> = own_rights(&scene, &selected.sel).into_iter().map(|x| x + dx).collect();
        let aligned = model.align(at, &rights, self.canvas.zoom);
        self.canvas.aligned = Some(aligned);
        let by = (aligned.at.0 - at.0, aligned.at.1 - at.1);
        let (dx, dy) = to_view.invert().unwrap_or(Affine::IDENTITY).apply_vec(by);
        (total.0 + dx, total.1 + dy)
    }
}
