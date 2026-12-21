//! New and moved text lines up with the text of the page before, so that pages
//! look alike. All positions are as displayed: from the top left, y down.

use super::canvas::PlacedPage;
use super::{ACCENT, App};
use crate::edit::NewText;
use crate::flow;
use crate::geom::{Affine, Point, Quad};
use crate::scene::{Scene, Selection};
use eframe::egui::{Pos2, Shape, Stroke, Ui, vec2};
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
}

/// The text that was put on the page last. What somebody added comes after
/// everything that was there before.
struct LastText {
    /// Start of its first baseline.
    at: Point,
    outline: Quad,
    /// More text that looks like it.
    look: NewText,
}

/// Where text ends up, and what it lines up with there.
#[derive(Clone, Copy)]
pub(super) struct Aligned {
    pub at: Point,
    has_left: bool,
    has_baseline: bool,
    /// Of the last text on the page before.
    outline: Quad,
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

impl Model {
    fn of(scene: &Scene) -> Option<Model> {
        let starts = scene.lines.iter().enumerate().filter_map(|(i, l)| {
            Some((i, start_of(scene, &Selection::Text { line: i, units: 0..l.units.len() })?))
        });
        let starts: Vec<(usize, Point)> = starts.collect();
        let (last, _) = starts.iter().max_by_key(|(i, _)| scene.lines[*i].runs.iter().max())?;
        let whole = Selection::Paragraph(flow::paragraph(scene, *last));
        let at = start_of(scene, &whole)?;
        let to_view = scene.page_box.to_view();
        let outline = scene.quad(&whole).map(|p| to_view.apply(p));
        let last = LastText { at, outline, look: NewText::like_line(scene, *last, at) };

        let mut lefts: Vec<f64> = starts.iter().map(|(_, at)| at.0).collect();
        lefts.sort_by(f64::total_cmp);
        let lefts = lefts.windows(2).filter(|w| w[1] - w[0] < SAME).map(|w| w[0]).collect();
        Some(Model { last, lefts })
    }

    /// `reach` is in PDF points.
    fn align(&self, at: Point, reach: f64) -> Aligned {
        let is_near = |a: f64, b: f64| (a - b).abs() <= reach;
        let others = self.lefts.iter().copied().filter(|x| is_near(*x, at.0));
        let closest = others.min_by(|a, b| (a - at.0).abs().total_cmp(&(b - at.0).abs()));
        let left = Some(self.last.at.0).filter(|x| is_near(*x, at.0)).or(closest);
        let baseline = Some(self.last.at.1).filter(|y| is_near(*y, at.1));
        Aligned {
            at: (left.unwrap_or(at.0), baseline.unwrap_or(at.1)),
            has_left: left.is_some(),
            has_baseline: baseline.is_some(),
            outline: self.last.outline,
        }
    }

    /// Line up new text. In the place of the last text it also looks like that.
    pub fn align_new(&self, text: &mut NewText, zoom: f32) -> Aligned {
        let aligned = self.align(text.at, REACH / zoom as f64);
        if aligned.at == self.last.at {
            *text = self.last.look.clone();
        }
        text.at = aligned.at;
        aligned
    }
}

impl Aligned {
    /// Lines through the page where the text lines up, and faintly where the
    /// last text on the page before is.
    pub fn paint(&self, ui: &Ui, page: PlacedPage, zoom: f32) {
        let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(page.rect));
        let on_screen = |(x, y): Point| page.rect.min + vec2(x as f32, y as f32) * zoom;
        let outline = self.outline.map(on_screen).to_vec();
        painter.add(Shape::closed_line(outline, Stroke::new(1.0, ACCENT.gamma_multiply(0.35))));
        let (at, stroke) = (on_screen(self.at), Stroke::new(1.0, ACCENT.gamma_multiply(0.8)));
        let dashed = |ends: [Pos2; 2]| painter.extend(Shape::dashed_line(&ends, stroke, 5.0, 4.0));
        if self.has_left {
            dashed([Pos2::new(at.x, page.rect.top()), Pos2::new(at.x, page.rect.bottom())]);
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

    /// Line up the selected text, which is being moved by `total` (page space).
    /// Returns how far it goes instead.
    pub(super) fn align_moved(&mut self, total: Point) -> Point {
        self.canvas.aligned = None;
        let Some(selected) = self.selected.clone() else { return total };
        let Some(scene) = self.selection_scene() else { return total };
        let Some(start) = start_of(&scene, &selected.sel) else { return total };
        let Some(model) = self.model_for(selected.page) else { return total };
        let to_view = scene.page_box.to_view();
        let (dx, dy) = to_view.apply_vec(total);
        let at = (start.0 + dx, start.1 + dy);
        let aligned = model.align(at, REACH / self.canvas.zoom as f64);
        self.canvas.aligned = Some(aligned);
        let by = (aligned.at.0 - at.0, aligned.at.1 - at.1);
        let (dx, dy) = to_view.invert().unwrap_or(Affine::IDENTITY).apply_vec(by);
        (total.0 + dx, total.1 + dy)
    }
}
