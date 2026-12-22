//! Marks on text, and new lines, arrows and boxes. All of them are shapes on
//! top of the page, which can be selected and changed like any other.

use super::{Category, NewResource, append, free_name, from_view, put, put_name};
use crate::document::Pdf;
use crate::geom::{Point, Quad};
use crate::scene::{Bounds, Rgb, Scene};
use crate::shape::outline;
use anyhow::Result;
use lopdf::dictionary;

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
const MIDDLE: std::ops::Range<f64> = 0.25..0.65;
/// A mark may be this much larger than the text, in points.
const SLACK: f64 = 1.0;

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

/// The marks of one kind on some text: filled areas that do not go beyond it.
pub fn marks_on(scene: &Scene, quads: &[Quad], mark: Mark) -> Vec<usize> {
    let mut text = Bounds::EMPTY;
    quads.iter().for_each(|q| text.add(q));
    let is_inside = |b: &Bounds| {
        b.x0 > text.x0 - SLACK && b.x1 < text.x1 + SLACK && b.y0 > text.y0 - SLACK && b.y1 < text.y1 + SLACK
    };
    let is_mark = |i: &usize| {
        let d = &scene.drawings[*i];
        d.is_visible() && !d.is_white && is_inside(&d.area) && d.paint.as_ref().is_some_and(|p| p.fill.is_some())
    };
    let is_kind = |i: &usize| is_strike(scene, *i, quads) == (mark == Mark::Strike);
    (0..scene.drawings.len()).filter(is_mark).filter(is_kind).collect()
}

/// Whether a drawing stays in the middle of the lines of text.
fn is_strike(scene: &Scene, i: usize, quads: &[Quad]) -> bool {
    let is_in_middle = |p: &Point| {
        quads.iter().any(|[a, _, _, d]| {
            let up = (d.0 - a.0, d.1 - a.1);
            let height = ((p.0 - a.0) * up.0 + (p.1 - a.1) * up.1) / (up.0 * up.0 + up.1 * up.1);
            MIDDLE.contains(&height)
        })
    };
    let paths = outline(scene, i);
    !paths.is_empty() && paths.iter().flatten().all(is_in_middle)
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
