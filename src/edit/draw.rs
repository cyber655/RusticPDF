//! Marks on text, and new lines, arrows and boxes. All of them are shapes on
//! top of the page, which can be selected and changed like any other.

use super::{Category, NewResource, Replacement, append, free_name, from_view, put, put_name, write_stream};
use crate::document::Pdf;
use crate::geom::{Affine, Point, Quad, quad_of};
use crate::scene::{Bounds, Rgb, Scene};
use crate::shape::outline;
use anyhow::{Context, Result};
use lopdf::dictionary;
use std::ops::Range;

/// How text is marked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    /// Color behind the letters.
    Highlight,
    /// A line through them.
    Strike,
}

/// Where the line through text is, from the lower to the upper end of its outline.
const STRIKE: (f64, f64) = (0.395, 0.45);
/// Lines of other programs are not at the same height, but still near the middle.
const MIDDLE: Range<f64> = 0.25..0.65;
/// Where the lower and the upper edge of a highlight are.
const FOOT: Range<f64> = -0.12..0.25;
const HEAD: Range<f64> = 0.75..1.12;
/// Letters next to each other may overlap a little, in points.
const TOUCH: f64 = 0.3;
/// Not more than a space is left over from a mark, in parts of the height of the line.
const SPACE: f64 = 0.3;
/// Larger drawings are no marks.
const MAX_OPS: usize = 2000;

/// Mark text on the page. There is one outline for each line of it. All of them
/// become one shape.
pub fn mark_text(pdf: &mut Pdf, scene: &Scene, quads: &[Quad], mark: Mark, color: Rgb) -> Result<()> {
    let mut out = vec![];
    let mut added = vec![];
    if mark == Mark::Highlight {
        // Like a real marker: what is below stays as dark as it is.
        let state = pdf.add(dictionary! { "Type" => "ExtGState", "BM" => "Multiply" });
        let name = free_name(pdf, &scene.streams[0].resources, Category::State, "GSMark", state, 0);
        put_name(&mut out, &name);
        put(&mut out, &[], "gs");
        added.push(NewResource { category: Category::State, name, object: state });
    }
    put(&mut out, &color.map(f64::from), "rg");
    let (low, high) = if mark == Mark::Strike { STRIKE } else { (0.0, 1.0) };
    for [a, b, c, d] in quads {
        let between = |from: &Point, to: &Point, k: f64| (from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k);
        put_polygon(&mut out, &[between(a, d, low), between(b, c, low), between(b, c, high), between(a, d, high)]);
    }
    put(&mut out, &[], "f");
    append(pdf, scene, out, added)
}

/// The marks of one kind on some text, also those that go beyond it.
pub fn marks_on(scene: &Scene, quads: &[Quad], mark: Mark) -> Vec<usize> {
    let mut text = Bounds::EMPTY;
    quads.iter().for_each(|q| text.add(q));
    let is_near = |i: &usize| {
        let both = scene.drawings[*i].area.intersect(&text);
        both.x1 > both.x0 && both.y1 > both.y0
    };
    let is_mark = |i: &usize| bars(scene, *i).iter().any(|bar| quads.iter().any(|q| cut(bar, q, mark).is_some()));
    (0..scene.drawings.len()).filter(is_near).filter(is_mark).collect()
}

/// Take the marks of one kind off some text. Other text they are on stays marked.
pub fn unmark_text(pdf: &mut Pdf, scene: &Scene, quads: &[Quad], mark: Mark) -> Result<()> {
    let mut ops = vec![];
    for i in marks_on(scene, quads, mark) {
        let drawing = &scene.drawings[i];
        let Some(paint) = &drawing.paint else { continue };
        let mut rest = bars(scene, i);
        for q in quads {
            rest = rest.into_iter().flat_map(|bar| cut(&bar, q, mark).unwrap_or_else(|| vec![bar])).collect();
        }
        let mut path = vec![];
        if !rest.is_empty() {
            let inverse = paint.ctm.invert().context("This mark cannot be changed")?;
            rest.iter().for_each(|bar| put_polygon(&mut path, &bar.map(|p| inverse.apply(p))));
            put(&mut path, &[], "f");
        }
        // The color and all else that was set before stays.
        ops.push(Replacement { op: drawing.ops.start, bytes: path });
        ops.extend(drawing.ops.clone().skip(1).map(Replacement::removed));
    }
    if ops.is_empty() { Ok(()) } else { write_stream(pdf, scene, 0, ops, vec![]) }
}

/// The filled rectangles a drawing consists of. None if there is anything else in it.
fn bars(scene: &Scene, i: usize) -> Vec<Quad> {
    let d = &scene.drawings[i];
    let is_filled = d.paint.as_ref().is_some_and(|p| p.fill.is_some() && p.stroke.is_none());
    if d.stream != 0 || d.is_white || !is_filled || !d.is_visible() || d.ops.len() > MAX_OPS {
        return vec![];
    }
    let bar = |path: Vec<Point>| match path[..] {
        [a, b, c, d] => Some([a, b, c, d]),
        [a, b, c, d, end] if end == a => Some([a, b, c, d]),
        _ => None,
    };
    outline(scene, i).into_iter().map(bar).collect::<Option<_>>().unwrap_or_default()
}

/// What is left of a bar without the part on a line of text. `None` if it does
/// not mark that line in this way.
fn cut(bar: &Quad, line: &Quad, mark: Mark) -> Option<Vec<Quad>> {
    let [a, b, _, d] = line;
    let (along, up) = ((b.0 - a.0, b.1 - a.1), (d.0 - a.0, d.1 - a.1));
    let length = along.0.hypot(along.1);
    // Points along the line, and parts of its height.
    let frame = Affine::new(along.0 / length, along.1 / length, up.0, up.1, a.0, a.1);
    let inverse = frame.invert()?;
    let mut at = Bounds::EMPTY;
    at.add(&bar.map(|p| inverse.apply(p)));
    let is_kind = match mark {
        Mark::Highlight => FOOT.contains(&at.y0) && HEAD.contains(&at.y1),
        Mark::Strike => MIDDLE.contains(&at.y0) && MIDDLE.contains(&at.y1),
    };
    if !is_kind || at.x1.min(length) - at.x0.max(0.0) < TOUCH {
        return None;
    }
    let is_left = |(x0, x1): &(f64, f64)| x1 - x0 > SPACE * up.0.hypot(up.1);
    let sides = [(at.x0, 0.0), (length, at.x1)].into_iter().filter(is_left);
    Some(sides.map(|(x0, x1)| quad_of(&frame, x0, at.y0, x1, at.y1)).collect())
}

fn put_polygon(out: &mut Vec<u8>, points: &[Point]) {
    put_path(out, points);
    put(out, &[], "h");
}

fn put_path(out: &mut Vec<u8>, points: &[Point]) {
    // More digits would only make the file larger.
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    for (i, (x, y)) in points.iter().enumerate() {
        put(out, &[round(*x), round(*y)], if i == 0 { "m" } else { "l" });
    }
}

/// A new shape. The points are where the mouse was, as displayed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NewShape {
    Line(Point, Point),
    /// Points at the second one.
    Arrow(Point, Point),
    /// Two opposite corners.
    Frame(Point, Point),
}

impl NewShape {
    /// The lines it consists of, as displayed.
    pub fn lines(&self, thickness: f64) -> Vec<Vec<Point>> {
        match *self {
            NewShape::Line(a, b) => vec![vec![a, b]],
            NewShape::Arrow(a, b) => {
                let length = (b.0 - a.0).hypot(b.1 - a.1).max(1e-6);
                let size = (6.0 + 3.0 * thickness).min(length);
                let (dx, dy) = ((b.0 - a.0) / length * size, (b.1 - a.1) / length * size);
                // Half as wide as long to each side.
                let side = |k: f64| (b.0 - dx - k * dy, b.1 - dy + k * dx);
                vec![vec![a, b], vec![side(0.5), b, side(-0.5)]]
            }
            NewShape::Frame(a, b) => vec![vec![a, (b.0, a.1), b, (a.0, b.1), a]],
        }
    }
}

/// Put a line, an arrow or a box on the page, as one shape.
pub fn add_shape(pdf: &mut Pdf, scene: &Scene, shape: &NewShape, color: Rgb, thickness: f64) -> Result<()> {
    let to_page = from_view(scene)?;
    let mut out = vec![];
    put(&mut out, &color.map(f64::from), "RG");
    put(&mut out, &[thickness], "w");
    if matches!(shape, NewShape::Arrow(..)) {
        // Round ends and corners.
        put(&mut out, &[1.0], "J");
        put(&mut out, &[1.0], "j");
    }
    for line in shape.lines(thickness) {
        let points: Vec<Point> = line.iter().map(|p| to_page.apply(*p)).collect();
        if matches!(shape, NewShape::Frame(..)) {
            put_polygon(&mut out, &points[..4]);
        } else {
            put_path(&mut out, &points);
        }
    }
    put(&mut out, &[], "S");
    append(pdf, scene, out, vec![])
}
