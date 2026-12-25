//! New and moved text lines up with the text of the page before, so that pages
//! look alike. The sides of text boxes also line up with text on the same page. All positions are as displayed: from the top left, y down.

use super::canvas::PlacedPage;
use super::text_box::Side;
use super::{ACCENT, App};
use crate::edit::NewText;
use crate::geom::{Affine, Point};
use crate::flow;
use crate::scene::{Scene, Selection};
use eframe::egui::{Pos2, Rect, Shape, Stroke, Ui, vec2};
use lopdf::ObjectId;
use std::rc::Rc;

/// Text this close (screen points) to a place where it lines up goes there.
const REACH: f64 = 6.0;
/// Left edges closer than this (PDF points) are the same.
const SAME: f64 = 0.5;

/// What text can line up with.
pub(super) struct Model {
    last: LastText,
    /// Left edges that several lines have.
    lefts: Vec<f64>,
    rights: Vec<f64>,
}

/// Where the sides of a text box can go.
#[derive(Default)]
pub(super) struct Edges {
    lefts: Vec<f64>,
    rights: Vec<f64>,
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
    has_baseline: bool,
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

/// Left and right end of the letters of a line, and its height. Nothing for
/// turned text.
fn ends_of(scene: &Scene, line: usize) -> Option<(f64, f64, f64)> {
    let l = &scene.lines[line];
    let units = flow::visible_units(l);
    let (left, y) = start_of(scene, &Selection::Text { line, units: units.clone() })?;
    let (from, to) = l.extent(&units);
    Some((left, left + to - from, y))
}

/// Right edges of the text on a page, without some of its lines: where the
/// widest lines of paragraphs end, where boxes do, and as far from the edge of
/// the page as the text is on the left.
fn rights_of(scene: &Scene, without: &[usize]) -> Vec<f64> {
    let lines = (0..scene.lines.len()).filter(|i| !without.contains(i));
    let lines: Vec<(usize, (f64, f64, f64))> = lines.filter_map(|i| Some((i, ends_of(scene, i)?))).collect();
    let is_widest = |(i, (left, right, y)): &(usize, (f64, f64, f64))| {
        let near = 2.0 * scene.lines[*i].size;
        !lines.iter().any(|(_, (l, r, other))| (other - y).abs() < near && *l < *right && *r > right + SAME && r > left)
    };
    let margin = lines.iter().map(|(_, (left, ..))| *left).reduce(f64::min);
    let margin = margin.map(|left| scene.page_box.size().0 - left);
    let boxes = lines.iter().filter_map(|(i, (left, ..))| Some(left + scene.box_width(*i)?));
    let widest = lines.iter().filter(|l| is_widest(l)).map(|(_, (_, right, _))| *right);
    widest.chain(boxes).chain(margin).collect()
}

/// Right edges of selected text: of its letters, and of its box if that has a
/// chosen width.
fn own_rights(scene: &Scene, sel: &Selection) -> Vec<f64> {
    let parts = scene.parts(sel);
    let ends = parts.iter().filter_map(|(line, units)| {
        let l = &scene.lines[*line];
        let last = units.clone().rev().find(|u| !l.units[*u].is_space())?;
        let (left, _) = start_of(scene, &Selection::Text { line: *line, units: units.start..last + 1 })?;
        let first = units.clone().find(|u| !l.units[*u].is_space())?;
        let (from, to) = l.extent(&(first..last + 1));
        Some((left, left + to - from))
    });
    let ends: Vec<(f64, f64)> = ends.collect();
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
    fn add(&mut self, scene: &Scene, without: &[usize]) {
        let lines = (0..scene.lines.len()).filter(|i| !without.contains(i));
        self.lefts.extend(lines.filter_map(|i| Some(ends_of(scene, i)?.0)));
        self.rights.extend(rights_of(scene, without));
    }

    /// Where the side of a box goes that is pulled to `x`.
    pub fn closest(&self, side: Side, x: f64, zoom: f32) -> Option<f64> {
        let places = if side == Side::Left { &self.lefts } else { &self.rights };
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

impl Model {
    fn of(scene: &Scene) -> Option<Model> {
        let starts = scene.lines.iter().enumerate().filter_map(|(i, l)| {
            Some((i, start_of(scene, &Selection::Text { line: i, units: 0..l.units.len() })?))
        });
        let starts: Vec<(usize, Point)> = starts.collect();
        let (last, _) = starts.iter().max_by_key(|(i, _)| scene.lines[*i].runs.iter().max())?;
        let whole = Selection::Paragraph(scene.paragraph(*last));
        let at = start_of(scene, &whole)?;
        let last = LastText { at, look: NewText::like_line(scene, *last, at) };

        let mut lefts: Vec<f64> = starts.iter().map(|(_, at)| at.0).collect();
        lefts.sort_by(f64::total_cmp);
        let lefts = lefts.windows(2).filter(|w| w[1] - w[0] < SAME).map(|w| w[0]).collect();
        Some(Model { last, lefts, rights: rights_of(scene, &[]) })
    }

    /// `rights` are the right edges of the text, which count if the left one
    /// does not line up. `reach` is in PDF points.
    fn align(&self, at: Point, rights: &[f64], reach: f64) -> Aligned {
        let is_near = |a: f64, b: f64| (a - b).abs() <= reach;
        let left = Some(self.last.at.0).filter(|x| is_near(*x, at.0)).or_else(|| closest(&self.lefts, at.0, reach));
        // With the left edge in place, the right one can only happen to fit.
        let (moved, reach_right) = left.map_or((0.0, reach), |x| (x - at.0, SAME));
        let fits = rights.iter().filter_map(|r| Some((r + moved, closest(&self.rights, r + moved, reach_right)?)));
        let right = fits.min_by(|a, b| (a.0 - a.1).abs().total_cmp(&(b.0 - b.1).abs()));
        let x = left.or(right.map(|(from, to)| at.0 + to - from)).unwrap_or(at.0);
        let baseline = Some(self.last.at.1).filter(|y| is_near(*y, at.1));
        Aligned {
            at: (x, baseline.unwrap_or(at.1)),
            has_left: left.is_some(),
            right: right.map(|(_, to)| to),
            has_baseline: baseline.is_some(),
        }
    }

    /// Line up new text. In the place of the last text it also looks like that.
    pub fn align_new(&self, text: &mut NewText, zoom: f32) -> Aligned {
        let aligned = self.align(text.at, &[], REACH / zoom as f64);
        if aligned.at == self.last.at {
            *text = self.last.look.clone();
        }
        text.at = aligned.at;
        aligned
    }
}

impl Aligned {
    /// Lines through the page where the text lines up.
    pub fn paint(&self, ui: &Ui, page: PlacedPage, zoom: f32) {
        let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(page.rect));
        let on_screen = |(x, y): Point| page.rect.min + vec2(x as f32, y as f32) * zoom;
        let (at, stroke) = (on_screen(self.at), Stroke::new(1.0, ACCENT.gamma_multiply(0.8)));
        let dashed = |ends: [Pos2; 2]| painter.extend(Shape::dashed_line(&ends, stroke, 5.0, 4.0));
        for x in self.has_left.then_some(self.at.0).into_iter().chain(self.right) {
            paint_edge(ui, page.rect, x, zoom);
        }
        if self.has_baseline {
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

    /// What text on a page can line up with. Nothing on the first page.
    pub(super) fn model_for(&mut self, page: ObjectId) -> Option<Model> {
        Model::of(&*self.scene_before(page)?)
    }

    /// Where the sides of a box on a page can go: to the edges of the other text
    /// there and on the page before.
    pub(super) fn edges_for(&mut self, page: ObjectId, scene: &Scene, own: &[usize]) -> Edges {
        let mut edges = Edges::default();
        edges.add(scene, own);
        if let Some(before) = self.scene_before(page) {
            edges.add(&before, &[]);
        }
        edges
    }

    /// Line up the selected text, which is being moved by `total` (page space).
    /// Returns how far it goes instead.
    pub(super) fn align_moved(&mut self, total: Point) -> Point {
        self.canvas.aligned = None;
        let Some(selected) = self.selected.clone().filter(|s| s.sel.is_text()) else { return total };
        let Some(scene) = self.selection_scene() else { return total };
        let Some(start) = start_of(&scene, &selected.sel) else { return total };
        let Some(model) = self.model_for(selected.page) else { return total };
        let to_view = scene.page_box.to_view();
        let (dx, dy) = to_view.apply_vec(total);
        let at = (start.0 + dx, start.1 + dy);
        let rights: Vec<f64> = own_rights(&scene, &selected.sel).into_iter().map(|x| x + dx).collect();
        let aligned = model.align(at, &rights, REACH / self.canvas.zoom as f64);
        self.canvas.aligned = Some(aligned);
        let by = (aligned.at.0 - at.0, aligned.at.1 - at.1);
        let (dx, dy) = to_view.invert().unwrap_or(Affine::IDENTITY).apply_vec(by);
        (total.0 + dx, total.1 + dy)
    }
}
