//! Lines, boxes and other shapes. Many programs put a single line together from
//! several pieces, and a box from many more. One click takes all of them.

use crate::geom::{Affine, Point, Quad, quad_center, quad_contains, quad_of};
use crate::lexer::Token;
use crate::scene::{Bounds, Paint, Rgb, Scene, Selection};

/// Up to this thickness (points), something long is a line and not an area.
const THICK: f64 = 6.0;
/// Pieces with a smaller gap belong together.
const TOUCH: f64 = 0.6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Line,
    /// Four sides made of separate lines.
    Frame,
    /// A single path: a box, a circle or anything else.
    Area,
}

/// Where a shape is and what it looks like.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub kind: Kind,
    /// Origin at the lower left corner as seen on the screen, x along the lower
    /// edge (or the line), unscaled points.
    pub frame: Affine,
    pub width: f64,
    pub height: f64,
    /// Of its lines, if it has any.
    pub thickness: Option<f64>,
    pub fill: Option<Rgb>,
    pub stroke: Option<Rgb>,
}

/// New colors and thickness. `None` leaves them as they are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub fill: Option<Rgb>,
    pub stroke: Option<Rgb>,
    pub thickness: Option<f64>,
}

type Points = Vec<Point>;

impl Shape {
    /// The shape that some drawings are together.
    pub fn of(scene: &Scene, drawings: &[usize]) -> Option<Shape> {
        let size = |i: &usize| (scene.drawings[*i].area.x1 - scene.drawings[*i].area.x0)
            .hypot(scene.drawings[*i].area.y1 - scene.drawings[*i].area.y0);
        let main = *drawings.iter().max_by(|a, b| size(a).total_cmp(&size(b)))?;
        let paint = scene.drawings[main].paint.as_ref()?;
        let place = |degrees: f64| {
            let turn = Affine::rotate_deg(degrees);
            let b = together(drawings.iter().filter_map(|i| extent_in(scene, *i, &turn)));
            let (x, y) = turn.apply((b.x0, b.y0));
            (turn.then(&Affine::translate(x, y)), b.x1 - b.x0, b.y1 - b.y0)
        };
        let base = scene.page_box.rotate as f64;
        let own = direction(scene, main).unwrap_or(base) - base;
        // Closest to upright. A line is not turned by more than a right angle.
        let is_straight = is_straight(scene, main);
        let step = if is_straight { 180.0 } else { 90.0 };
        let mut turn = own - (own / step).round() * step;
        let (mut frame, mut width, mut height) = place(base + turn);
        let is_line = drawings.len() == 1 && is_straight || is_long(width.min(height), width.max(height));
        if is_line && !is_straight && height > width {
            turn += if turn > 0.0 { -90.0 } else { 90.0 };
            (frame, width, height) = place(base + turn);
        }
        let kind = match drawings.len() {
            _ if is_line => Kind::Line,
            1 => Kind::Area,
            _ => Kind::Frame,
        };
        let thickness = match kind {
            Kind::Line => Some(height),
            Kind::Frame => extent_in(scene, main, &Affine::rotate_deg(base + turn)).map(|b| thinner(&b)),
            Kind::Area => paint.stroke.map(|_| paint.thickness),
        };
        Some(Shape { kind, frame, width, height, thickness, fill: paint.fill, stroke: paint.stroke })
    }

    pub fn quad(&self) -> Quad {
        quad_of(&self.frame, 0.0, 0.0, self.width, self.height)
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            Kind::Line => "Line",
            Kind::Frame => "Box",
            Kind::Area => "Shape",
        }
    }

    /// The shape after a change. `m` works in page space and keeps right angles.
    pub fn changed(&self, m: &Affine, thickness: Option<f64>) -> Shape {
        let q = self.quad().map(|p| m.apply(p));
        let (dx, dy) = (q[1].0 - q[0].0, q[1].1 - q[0].1);
        let turn = if *m == Affine::IDENTITY { Affine { e: 0.0, f: 0.0, ..self.frame } } else { Affine::rotate_deg(dy.atan2(dx).to_degrees()) };
        let mut out = Shape {
            frame: turn.then(&Affine::translate(q[0].0, q[0].1)),
            width: dx.hypot(dy),
            height: (q[3].0 - q[0].0).hypot(q[3].1 - q[0].1),
            ..*self
        };
        if self.kind == Kind::Line {
            // It gets thicker to both sides.
            let height = thickness.unwrap_or(out.height);
            out.frame = Affine::translate(0.0, (out.height - height) / 2.0).then(&out.frame);
            (out.height, out.thickness) = (height, Some(height));
        } else {
            out.thickness = thickness.filter(|_| self.thickness.is_some()).or(self.thickness);
        }
        out
    }

    /// Where a point of this shape is after the change to another one.
    pub fn follow(&self, to: &Shape, p: Point) -> Point {
        let Some(inverse) = self.frame.invert() else { return p };
        let (x, y) = inverse.apply(p);
        // The sides of a box keep their thickness when it grows.
        let (t, t_new) = match (self.kind, self.thickness, to.thickness) {
            (Kind::Frame, Some(a), Some(b)) => (a, b),
            _ => (0.0, 0.0),
        };
        let along = |v: f64, size: f64, new: f64| {
            let inner = size - 2.0 * t;
            if t > 0.0 && v <= t {
                v * t_new / t
            } else if t > 0.0 && v >= size - t {
                new - (size - v) * t_new / t
            } else if inner > 1e-9 {
                t_new + (v - t) * (new - 2.0 * t_new) / inner
            } else {
                v
            }
        };
        to.frame.apply((along(x, self.width, to.width), along(y, self.height, to.height)))
    }

    /// The change of the whole area as a transform in page space.
    pub fn transform_to(&self, to: &Shape) -> Option<Affine> {
        let unit = |s: &Shape| Affine::scale(s.width, s.height).then(&s.frame);
        Some(unit(self).invert()?.then(&unit(to)))
    }
}

/// Stretch what is in a quad by factors along its sides. What is at `fixed`
/// (0 to 1 in both directions) stays there.
pub fn stretch(quad: &Quad, (kx, ky): (f64, f64), fixed: Point) -> Affine {
    let (dx, dy) = (quad[1].0 - quad[0].0, quad[1].1 - quad[0].1);
    let turn = Affine::rotate_deg(dy.atan2(dx).to_degrees());
    let across = (quad[3].0 - quad[0].0, quad[3].1 - quad[0].1);
    let at = |i: fn(Point) -> f64| i(quad[0]) + fixed.0 * i((dx, dy)) + fixed.1 * i(across);
    let back = Affine::rotate_deg(-dy.atan2(dx).to_degrees());
    back.then(&Affine::scale(kx, ky)).then(&turn).around((at(|p| p.0), at(|p| p.1)))
}

fn together(all: impl Iterator<Item = Bounds>) -> Bounds {
    let mut out = Bounds::EMPTY;
    all.for_each(|b| out.add(&b.corners()));
    out
}

fn thinner(b: &Bounds) -> f64 {
    (b.x1 - b.x0).min(b.y1 - b.y0)
}

fn is_long(thickness: f64, length: f64) -> bool {
    thickness <= THICK && length >= 3.0 * thickness
}

/// The path of a drawing in page space, curves as many short lines.
pub(crate) fn outline(scene: &Scene, i: usize) -> Vec<Points> {
    const STEPS: usize = 8;
    let d = &scene.drawings[i];
    let Some(paint) = &d.paint else { return vec![] };
    let mut out: Vec<Points> = vec![];
    for op in &scene.streams[d.stream].ops[d.ops.clone()] {
        let n: Vec<f64> = op.args.iter().filter_map(Token::num).collect();
        let p: Points = n.as_chunks::<2>().0.iter().map(|p| paint.ctm.apply((p[0], p[1]))).collect();
        match (&op.name[..], &p[..]) {
            (b"m", [p]) => out.push(vec![*p]),
            (b"re", _) => {
                let Some([x, y, w, h]) = op.nums() else { continue };
                let q = quad_of(&paint.ctm, x, y, x + w, y + h);
                out.push(vec![q[0], q[1], q[2], q[3], q[0]]);
            }
            (b"h", _) => {
                if let Some(path) = out.last_mut() {
                    path.push(path[0]);
                }
            }
            (name, [.., end]) => {
                let Some(path) = out.last_mut() else { continue };
                let start = path[path.len() - 1];
                let (a, b) = match (name, &p[..]) {
                    (b"c", [a, b, _]) => (*a, *b),
                    (b"v", [b, _]) => (start, *b),
                    (b"y", [a, _]) => (*a, *end),
                    _ => {
                        path.push(*end);
                        continue;
                    }
                };
                path.extend((1..=STEPS).map(|s| {
                    let t = s as f64 / STEPS as f64;
                    let mix = |i: fn(&Point) -> f64| {
                        let u = 1.0 - t;
                        u * u * u * i(&start) + 3.0 * u * u * t * i(&a) + 3.0 * u * t * t * i(&b) + t * t * t * i(end)
                    };
                    (mix(|p| p.0), mix(|p| p.1))
                }));
            }
            _ => {}
        }
    }
    out
}

/// The direction of a straight line or a rectangle in degrees.
fn direction(scene: &Scene, i: usize) -> Option<f64> {
    let d = &scene.drawings[i];
    // Nothing with many points is a line or a rectangle.
    if d.ops.len() > 8 {
        return None;
    }
    let sides: Vec<Point> = outline(scene, i)
        .iter()
        .flat_map(|path| path.windows(2).map(|w| (w[1].0 - w[0].0, w[1].1 - w[0].1)).collect::<Points>())
        .filter(|(x, y)| x.hypot(*y) > 1e-3)
        .collect();
    let longest = sides.iter().max_by(|a, b| a.0.hypot(a.1).total_cmp(&b.0.hypot(b.1)))?;
    let length = longest.0.hypot(longest.1);
    let fits = |(x, y): &Point| {
        let size = length * x.hypot(*y);
        let (along, across) = ((x * longest.0 + y * longest.1) / size, (x * longest.1 - y * longest.0) / size);
        along.abs() < 0.01 || across.abs() < 0.01
    };
    let angle = longest.1.atan2(longest.0).to_degrees();
    // Without the noise of numbers that were rounded in the file.
    let right = (angle / 90.0).round() * 90.0;
    sides.iter().all(fits).then_some(if (angle - right).abs() < 0.01 { right } else { angle })
}

/// A single stroke from one point to another, however short.
fn is_straight(scene: &Scene, i: usize) -> bool {
    let d = &scene.drawings[i];
    let has_stroke = d.paint.as_ref().is_some_and(|p| p.stroke.is_some());
    has_stroke && matches!(&scene.streams[d.stream].ops[d.ops.clone()], [a, b, _] if a.name == b"m" && b.name == b"l")
}

/// Extent of a drawing with its thickness, in coordinates turned by `turn`.
fn extent_in(scene: &Scene, i: usize, turn: &Affine) -> Option<Bounds> {
    let paint = scene.drawings[i].paint.as_ref()?;
    let inverse = turn.invert()?;
    let mut b = Bounds::EMPTY;
    for path in outline(scene, i) {
        b.add(&path.into_iter().map(|p| inverse.apply(p)).collect::<Points>());
    }
    if paint.stroke.is_some() {
        let half = paint.thickness / 2.0;
        let (flat_x, flat_y) = (b.x1 - b.x0 < 1e-3, b.y1 - b.y0 < 1e-3);
        // The box around an area goes along the middle of its lines.
        if flat_x || flat_y {
            if flat_x {
                (b.x0, b.x1) = (b.x0 - half, b.x1 + half);
            }
            if flat_y {
                (b.y0, b.y1) = (b.y0 - half, b.y1 + half);
            }
        }
    }
    (b.x1 >= b.x0).then_some(b)
}

/// A piece of a line, seen along the direction it is compared in.
#[derive(Clone, Copy)]
struct Piece {
    drawing: usize,
    along: (f64, f64),
    across: (f64, f64),
}

impl Piece {
    fn flipped(self) -> Piece {
        Piece { along: self.across, across: self.along, ..self }
    }

    fn is_line(&self) -> bool {
        is_long(self.across.1 - self.across.0, self.along.1 - self.along.0)
    }

    fn has_same(&self, other: &Piece, tolerance: f64) -> bool {
        (self.across.0 - other.across.0).abs() < tolerance && (self.across.1 - other.across.1).abs() < tolerance
    }
}

/// A line of pieces that touch each other.
struct Chain {
    whole: Piece,
    members: Vec<usize>,
}

/// All pieces that continue one of them in its direction.
fn chain(pieces: &[Piece], from: &Piece) -> Chain {
    let mut same: Vec<&Piece> = pieces.iter().filter(|p| p.has_same(from, 0.3)).collect();
    same.sort_by(|a, b| a.along.0.total_cmp(&b.along.0));
    let mut out = Chain { whole: *from, members: vec![] };
    let mut end = f64::MIN;
    for p in same {
        if p.along.0 > end + TOUCH {
            if out.members.contains(&from.drawing) {
                break;
            }
            out = Chain { whole: *p, members: vec![] };
        }
        end = end.max(p.along.1);
        out.whole.along.1 = end;
        out.members.push(p.drawing);
    }
    out
}

/// The four sides of a box, if a line is one of them and nothing else is
/// connected to it, as in a table.
fn frame(pieces: &[Piece], side: &Chain) -> Option<Vec<usize>> {
    let flipped: Vec<Piece> = pieces.iter().map(|p| p.flipped()).collect();
    let own = &side.whole;
    let near = own.across.1 - own.across.0 + TOUCH;
    let is_near = |a: f64, b: f64| (a - b).abs() < near;
    // The sides at both ends go in the same direction and equally far.
    let at_end = |x: f64, outer: fn(&Piece) -> f64| {
        let starts = |p: &&Piece| {
            p.is_line() && is_near(outer(p), x) && p.along.0 < own.across.1 + TOUCH && p.along.1 > own.across.0 - TOUCH
        };
        flipped.iter().find(starts).map(|p| chain(&flipped, p))
    };
    let (left, right) = (at_end(own.along.0, |p| p.across.0)?, at_end(own.along.1, |p| p.across.1)?);
    let (a, b) = (left.whole.along, right.whole.along);
    if !is_near(a.0, b.0) || !is_near(a.1, b.1) {
        return None;
    }
    let far = match (is_near(a.0, own.across.0), is_near(a.1, own.across.1)) {
        (true, false) => a.1,
        (false, true) => a.0,
        _ => return None,
    };
    let is_opposite = |p: &&Piece| {
        p.is_line() && (is_near(p.across.0, far) || is_near(p.across.1, far)) && p.along.0 < own.along.1 && p.along.1 > own.along.0
    };
    let opposite = chain(pieces, pieces.iter().find(is_opposite)?);
    let o = opposite.whole.along;
    if !is_near(o.0, own.along.0) || !is_near(o.1, own.along.1) {
        return None;
    }
    let mut members = [&side.members[..], &left.members, &right.members, &opposite.members].concat();
    members.sort_unstable();
    members.dedup();
    let (x, y) = ((own.along.0.min(o.0), own.along.1.max(o.1)), (a.0.min(b.0), a.1.max(b.1)));
    let touches = |p: &Piece| {
        let overlaps = |by: f64| {
            p.along.0 < x.1 + by && p.along.1 > x.0 - by && p.across.0 < y.1 + by && p.across.1 > y.0 - by
        };
        let is_inside = p.along.0 > x.0 + near && p.along.1 < x.1 - near && p.across.0 > y.0 + near && p.across.1 < y.1 - near;
        overlaps(0.3) && !is_inside
    };
    let is_alone = pieces.iter().all(|p| members.binary_search(&p.drawing).is_ok() || !touches(p));
    is_alone.then_some(members)
}

/// Everything that one click on a drawing selects.
pub(crate) fn whole(scene: &Scene, i: usize) -> Vec<usize> {
    let d = &scene.drawings[i];
    let Some(own) = &d.paint else { return vec![i] };
    let turn = Affine::rotate_deg(direction(scene, i).unwrap_or(0.0));
    let piece = |i: usize| {
        let b = extent_in(scene, i, &turn)?;
        let is_thin = thinner(&b) <= THICK;
        is_thin.then_some(Piece { drawing: i, along: (b.x0, b.x1), across: (b.y0, b.y1) })
    };
    let Some(mut me) = piece(i) else { return vec![i] };
    let is_like = |p: &Paint| (p.fill, p.stroke) == (own.fill, own.stroke);
    let others = scene.drawings.iter().enumerate();
    let others = others.filter(|(_, o)| o.stream == d.stream && o.ops.len() <= 8 && o.paint.as_ref().is_some_and(is_like));
    let mut pieces: Vec<Piece> = others.filter_map(|(k, _)| piece(k)).collect();
    if me.along.1 - me.along.0 < me.across.1 - me.across.0 {
        (me, pieces) = (me.flipped(), pieces.into_iter().map(Piece::flipped).collect());
    }
    let mut line = chain(&pieces, &me);
    if !line.whole.is_line() {
        // A corner belongs to both directions.
        (me, pieces) = (me.flipped(), pieces.into_iter().map(Piece::flipped).collect());
        line = chain(&pieces, &me);
    }
    if !line.whole.is_line() {
        return vec![i];
    }
    let mut members = frame(&pieces, &line).unwrap_or(line.members);
    members.sort_unstable();
    members
}

/// What counts as inside where a path overlaps itself.
#[derive(Clone, Copy, PartialEq)]
enum FillRule {
    NonZero,
    EvenOdd,
}

impl FillRule {
    /// Of an operator that fills a path.
    fn of(name: &[u8]) -> Self {
        if name.ends_with(b"*") { FillRule::EvenOdd } else { FillRule::NonZero }
    }
}

/// Whether a point is inside of a path.
fn is_inside(paths: &[Points], (x, y): Point, rule: FillRule) -> bool {
    let mut winding = 0;
    for path in paths {
        let closing = path.last().copied().zip(path.first().copied());
        for (a, b) in path.windows(2).map(|w| (w[0], w[1])).chain(closing) {
            if (a.1 > y) != (b.1 > y) && x < a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0) {
                winding += if rule == FillRule::EvenOdd || b.1 > a.1 { 1 } else { -1 };
            }
        }
    }
    match rule {
        FillRule::EvenOdd => winding % 2 != 0,
        FillRule::NonZero => winding != 0,
    }
}

fn distance((x, y): Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = ((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy).max(1e-12);
    let t = t.clamp(0.0, 1.0);
    (x - a.0 - t * dx).hypot(y - a.1 - t * dy)
}

/// Whether there is something to see of a drawing at a point.
fn covers(scene: &Scene, i: usize, p: Point, slack: f64) -> bool {
    let d = &scene.drawings[i];
    let (a, page) = (&d.area, &scene.page_box);
    let Some(paint) = &d.paint else { return false };
    if d.is_white || !d.is_visible() || p.0 < a.x0 - slack || p.0 > a.x1 + slack || p.1 < a.y0 - slack || p.1 > a.y1 + slack {
        return false;
    }
    // The background of a page would only be in the way.
    if a.x1 - a.x0 > 0.95 * (page.x1 - page.x0) && a.y1 - a.y0 > 0.95 * (page.y1 - page.y0) {
        return false;
    }
    if thinner(&paint.extent) <= THICK && direction(scene, i).is_some_and(|a| a % 90.0 == 0.0) {
        return true;
    }
    let paths = outline(scene, i);
    let near = |path: &Points, reach: f64| path.windows(2).any(|w| distance(p, w[0], w[1]) <= reach);
    let reach = slack + if paint.stroke.is_some() { paint.thickness / 2.0 } else { 0.0 };
    // White inside of a box looks like the page.
    let fills = paint.fill.is_some_and(|c| c != [1.0; 3]);
    let last = &scene.streams[d.stream].ops[d.ops.end - 1].name;
    fills && is_inside(&paths, p, FillRule::of(last)) || paths.iter().any(|path| near(path, reach))
}

/// Where an operator is, from the page down to its stream. What is painted later has
/// a larger one.
pub(crate) fn order(scene: &Scene, mut stream: usize, op: usize) -> Vec<usize> {
    let mut path = vec![op];
    while let Some(shown_by) = scene.streams[stream].parent {
        path.insert(0, shown_by.op);
        stream = shown_by.stream;
    }
    path
}

/// What is under a point where there is no text: the topmost picture or shape.
pub fn hit(scene: &Scene, p: Point, slack: f64) -> Option<Selection> {
    let is_hit = |i: &usize| !scene.pictures[*i].is_patch && quad_contains(&scene.quad(&Selection::Picture(*i)), p, slack);
    let picture = (0..scene.pictures.len()).rev().find(is_hit);
    // Lines are hard to hit exactly.
    let drawing = (0..scene.drawings.len()).rev().find(|i| covers(scene, *i, p, 2.0 * slack));
    match (picture, drawing) {
        (Some(i), Some(k)) => {
            let (a, b) = (&scene.pictures[i], &scene.drawings[k]);
            let is_above = order(scene, b.stream, b.ops.start) > order(scene, a.stream, a.op);
            Some(if is_above { Selection::Drawing(whole(scene, k)) } else { Selection::Picture(i) })
        }
        (Some(i), None) => Some(Selection::Picture(i)),
        (None, Some(k)) => Some(Selection::Drawing(whole(scene, k))),
        (None, None) => None,
    }
}

/// Whether a shape is still about where a quad is.
pub fn is_at(scene: &Scene, drawings: &[usize], quad: &Quad) -> bool {
    let Some(shape) = Shape::of(scene, drawings) else { return false };
    let (a, b) = (quad_center(&shape.quad()), quad_center(quad));
    (a.0 - b.0).hypot(a.1 - b.1) < 1.5
}
