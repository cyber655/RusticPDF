//! The box around whole lines of text: where it is, and what can be pulled. The
//! sides change where the lines are broken, the corners the size of the letters.

use super::canvas::{PlacedPage, to_page};
use super::{ACCENT, App, Selected};
use crate::flow::{self, Flow};
use crate::geom::{Affine, Point, Quad, quad_contains, quad_of};
use crate::scene::{Bounds, Granularity, Line, Scene, Selection};
use eframe::egui::{Color32, CursorIcon, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, Vec2};
use std::rc::Rc;

/// Space between the letters and the frame (screen points): beside and above.
/// It leaves room to grab the frame without hitting the text.
const PAD: (f64, f64) = (10.0, 6.0);
/// A side can be grabbed this close to it (screen points).
const REACH: f32 = 6.0;
const CORNER_REACH: f32 = 10.0;
/// A box is at least this wide if there is room, in parts of the size of the letters.
pub(super) const LEAST_WIDTH: f64 = 2.0;
/// Pulling a corner by less never makes the letters twice as large (screen points).
const LEAST_DOUBLING: f64 = 120.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Side {
    Left,
    Right,
}

/// Space around text of this size, in PDF points.
pub(super) fn pad(size: f64, zoom: f32) -> (f64, f64) {
    let zoom = zoom as f64;
    ((0.3 * size).max(PAD.0 / zoom), (0.15 * size).max(PAD.1 / zoom))
}

/// The lines of a selection that has nothing but whole lines. Only these have
/// a box; a single word has none.
pub(super) fn whole_lines(scene: &Scene, sel: &Selection) -> Option<Vec<usize>> {
    match sel {
        Selection::Paragraph(lines) => Some(lines.clone()),
        Selection::Text { line, units } => {
            let all = flow::visible_units(&scene.lines[*line]);
            (units.start <= all.start && units.end >= all.end).then(|| vec![*line])
        }
        Selection::Picture(_) | Selection::Drawing(_) | Selection::Group(_) => None,
    }
}

/// Where the lines of a text can be.
#[derive(Clone, Copy)]
struct Column {
    sides: (f64, f64),
    /// Some line is full, or the width was chosen.
    is_filled: bool,
}

/// Where a box ends whose text has not filled a line yet: right behind the text, which
/// ends at `end`. Its lines can go from one of the `sides` to the other.
pub(super) fn right_behind(end: f64, sides: (f64, f64), size: f64) -> f64 {
    end.max(sides.1.min(sides.0 + LEAST_WIDTH * size))
}

/// The columns of the boxes that are shown. Finding them takes long on pages with
/// very much text, and they are needed in every frame.
#[derive(Default)]
pub(super) struct KnownSides(Vec<KnownBox>);

struct KnownBox {
    scene: Rc<Scene>,
    lines: Vec<usize>,
    column: Column,
}

impl KnownSides {
    fn of(&mut self, scene: &Rc<Scene>, lines: &[usize]) -> Column {
        if let Some(known) = self.0.iter().find(|b| Rc::ptr_eq(&b.scene, scene) && b.lines == lines) {
            return known.column;
        }
        let flow = Flow::whole(scene, lines);
        let is_filled = scene.box_width(lines[0]).is_some() || flow.is_wrapped();
        let column = Column { sides: flow.sides(), is_filled };
        // What is selected and what is under the mouse, with some to spare.
        self.0.truncate(5);
        self.0.insert(0, KnownBox { scene: scene.clone(), lines: lines.to_vec(), column });
        column
    }
}

/// What can be pulled at a box: its sides for the width, its corners for the
/// size of the letters. Corners as in [`Quad`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Grip {
    Side(Side),
    Corner(usize),
}

/// The grip of a box on the screen that is close to a point.
pub(super) fn grip_near(c: &[Pos2; 4], p: Pos2) -> Option<Grip> {
    let (left, right) = (Beside::of(c[0], c[3], p), Beside::of(c[1], c[2], p));
    let (side, near) = if left.distance < right.distance { (Side::Left, left) } else { (Side::Right, right) };
    // Low boxes need some place for the sides between their corners.
    if near.distance <= REACH && (0.25..=0.75).contains(&near.at) {
        return Some(Grip::Side(side));
    }
    let corner = (0..4).min_by(|a, b| p.distance(c[*a]).total_cmp(&p.distance(c[*b])))?;
    if p.distance(c[corner]) <= CORNER_REACH {
        return Some(Grip::Corner(corner));
    }
    (near.distance <= REACH).then_some(Grip::Side(side))
}

/// Where a point is beside a line from one end to the other.
struct Beside {
    distance: f32,
    /// 0 at the first end, 1 at the other one.
    at: f32,
}

impl Beside {
    fn of(a: Pos2, b: Pos2, p: Pos2) -> Beside {
        let along = b - a;
        let at = ((p - a).dot(along) / along.length_sq().max(1e-6)).clamp(0.0, 1.0);
        Beside { distance: p.distance(a + along * at), at }
    }
}

/// To which sides a corner points: right or left, up or down.
fn outwards(corner: usize) -> (f64, f64) {
    [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)][corner]
}

/// The mouse pointer for a grip of a box.
pub(super) fn grip_cursor(c: &[Pos2; 4], grip: Grip) -> CursorIcon {
    let (along, up) = ((c[1] - c[0]).normalized(), (c[3] - c[0]).normalized());
    cursor_along(match grip {
        Grip::Side(_) => along,
        Grip::Corner(i) => along * outwards(i).0 as f32 + up * outwards(i).1 as f32,
    })
}

/// The mouse pointer for pulling into a direction or back.
pub(super) fn cursor_along(way: Vec2) -> CursorIcon {
    // The y axis of the screen points down.
    match way.angle().to_degrees().rem_euclid(180.0) {
        a if !(22.5..157.5).contains(&a) => CursorIcon::ResizeHorizontal,
        a if a < 67.5 => CursorIcon::ResizeNwSe,
        a if a < 112.5 => CursorIcon::ResizeVertical,
        _ => CursorIcon::ResizeNeSw,
    }
}

/// How far a corner has to be pulled until the letters are twice as large. Along
/// a flat line, pulling up or down would do nothing, and at a very short one
/// every bit would do a lot.
pub(super) fn doubling(letters: &Quad, corner: usize, zoom: f64) -> Point {
    let way = |to: Point| (to.0 - letters[0].0, to.1 - letters[0].1);
    let (along, up) = (way(letters[1]), way(letters[3]));
    let (width, height) = (along.0.hypot(along.1).max(1e-6), up.0.hypot(up.1).max(1e-6));
    let least = width.max(LEAST_DOUBLING / zoom.max(1e-6));
    let (x, y) = outwards(corner);
    let (kx, ky) = (x * least / width, y * height.max(0.5 * least) / height);
    (along.0 * kx + up.0 * ky, along.1 * kx + up.1 * ky)
}

/// The size of the letters, as a factor, after pulling a corner by some way.
pub(super) fn factor(by: Point, doubling: Point) -> f64 {
    let length2 = doubling.0 * doubling.0 + doubling.1 * doubling.1;
    1.0 + (by.0 * doubling.0 + by.1 * doubling.1) / length2.max(1e-9)
}

/// The right side of a box whose width is only guessed, after its letters went
/// from `before` to `after`: it stays where it is if they still fit. Both sides
/// and `widest`, the end of the letters, are from the start of the baseline.
pub(super) fn right_after(right: f64, widest: f64, before: &Affine, after: &Affine) -> f64 {
    let stays = after.invert().map_or(right, |m| m.apply(before.apply((right, 0.0))).0);
    right.min(stays.max(widest))
}

pub(super) fn paint(ui: &Ui, c: &[Pos2; 4], stroke: Stroke) {
    ui.painter().add(Shape::closed_line(c.to_vec(), stroke));
}

/// The grips at the sides and corners.
pub(super) fn paint_grips(ui: &Ui, c: &[Pos2; 4]) {
    for (low, high) in [(c[0], c[3]), (c[1], c[2])] {
        let (middle, side) = (low + (high - low) / 2.0, high - low);
        let half = side.normalized() * (0.25 * side.length()).clamp(4.0, 12.0);
        for (width, color) in [(9.0, ACCENT), (6.0, Color32::WHITE)] {
            let more = side.normalized() * (width - 6.0) / 2.0;
            ui.painter().line_segment([middle - half - more, middle + half + more], Stroke::new(width, color));
        }
    }
    for corner in c {
        let square = Rect::from_center_size(*corner, Vec2::splat(8.0));
        ui.painter().rect(square, 2, Color32::WHITE, Stroke::new(1.5, ACCENT), StrokeKind::Middle);
    }
}

impl App {
    /// The frame of some lines that were changed by `m`. `letters` is where these
    /// are now. It ends behind the text until a line is full, unless it has to have
    /// the `whole_width` that the text can fill.
    fn frame(&mut self, scene: &Rc<Scene>, lines: &[usize], letters: &Quad, m: &Affine, whole_width: bool) -> Option<Quad> {
        let line = &scene.lines[lines[0]];
        let to_page = line.frame.then(m);
        let inverse = to_page.invert()?;
        let mut b = Bounds::EMPTY;
        b.add(&letters.map(|p| inverse.apply(p)));
        let column = self.known_sides.of(scene, lines);
        let (left, mut right) = column.sides;
        if !column.is_filled && !whole_width {
            right = right_behind(b.x1, column.sides, line.size);
        } else if scene.box_width(lines[0]).is_none() && (m.det().abs() - 1.0).abs() > 1e-6 {
            right = right_after(right, b.x1, &line.frame, &to_page);
        }
        let (x, y) = pad(line.size, self.canvas.zoom * m.det().abs().sqrt() as f32);
        Some(quad_of(&to_page, b.x0.min(left) - x, b.y0 - y, b.x1.max(right) + x, b.y1 + y))
    }

    /// The box of the selected text, including an unfinished change.
    pub(super) fn selected_frame(&mut self, letters: &Quad) -> Option<Quad> {
        let sel = self.selected.as_ref()?.sel.clone();
        let scene = self.selection_scene()?;
        let lines = whole_lines(&scene, &sel)?;
        let m = self.adjust.as_ref().map_or(Affine::IDENTITY, |a| a.m);
        self.frame(&scene, &lines, letters, &m, false)
    }

    /// The frame around the selected or edited text, in page space.
    pub fn text_frame(&mut self) -> Option<Quad> {
        if let Some(frame) = self.edited_frame() {
            return Some(frame);
        }
        let letters = self.placement()?.quad;
        self.selected_frame(&letters)
    }

    /// The outline of something that could be selected.
    pub(super) fn outline_of(&mut self, scene: &Rc<Scene>, sel: &Selection) -> Quad {
        self.area_of(scene, sel, false)
    }

    fn area_of(&mut self, scene: &Rc<Scene>, sel: &Selection, whole_width: bool) -> Quad {
        let quad = scene.quad(sel);
        let lines = whole_lines(scene, sel);
        lines.and_then(|l| self.frame(scene, &l, &quad, &Affine::IDENTITY, whole_width)).unwrap_or(quad)
    }

    /// What a click selects: what is there or, on an empty place, the text that could
    /// go on there.
    pub(super) fn pick_or_box(&mut self, pos: Pos2, page: Option<PlacedPage>) -> Option<Selected> {
        self.pick(pos, page).or_else(|| self.pick_box(pos, page?))
    }

    fn pick_box(&mut self, pos: Pos2, page: PlacedPage) -> Option<Selected> {
        if !matches!(self.granularity, Granularity::Paragraph | Granularity::Line) {
            return None;
        }
        let scene = self.scene(page.id)?;
        let p = to_page(&scene, page.rect, self.canvas.zoom, pos)?;
        // How far away the closest lines are, in parts of their size.
        let distance = |(i, line): (usize, &Line)| {
            let (x, y) = line.frame.invert()?.apply(p);
            let (left, right) = line.extent(&(0..line.units.len()));
            let size = line.size.max(0.1);
            let (up, beside) = ((y / size - 0.3).abs(), (left - x).max(x - right).max(0.0) / size);
            // A line at the same height comes before those above and below.
            (up < 2.0).then_some((100.0 * up.max(0.8) + beside, i))
        };
        let mut near: Vec<(f64, usize)> = scene.lines.iter().enumerate().filter_map(distance).collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.into_iter().take(3).find_map(|(_, i)| {
            let sel = match self.granularity {
                Granularity::Paragraph => Selection::Paragraph(scene.paragraph(i)),
                _ => Selection::Text { line: i, units: 0..scene.lines[i].units.len() },
            };
            quad_contains(&self.area_of(&scene, &sel, true), p, 0.0).then_some(Selected { page: page.id, sel })
        })
    }
}
