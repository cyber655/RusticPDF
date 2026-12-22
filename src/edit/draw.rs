//! Marks on text, and new lines, arrows and boxes. All of them are shapes on
//! top of the page, which can be selected and changed like any other.

use super::{Category, NewResource, append, free_name, put, put_name};
use crate::document::Pdf;
use crate::geom::{Point, Quad};
use crate::scene::{Bounds, Rgb, Scene};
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

/// The marks on some text: filled areas that do not go beyond it.
pub fn marks_on(scene: &Scene, quads: &[Quad]) -> Vec<usize> {
    let mut text = Bounds::EMPTY;
    quads.iter().for_each(|q| text.add(q));
    let is_inside = |b: &Bounds| {
        b.x0 > text.x0 - SLACK && b.x1 < text.x1 + SLACK && b.y0 > text.y0 - SLACK && b.y1 < text.y1 + SLACK
    };
    let is_mark = |i: &usize| {
        let d = &scene.drawings[*i];
        d.is_visible() && !d.is_white && is_inside(&d.area) && d.paint.as_ref().is_some_and(|p| p.fill.is_some())
    };
    (0..scene.drawings.len()).filter(is_mark).collect()
}

fn put_polygon(out: &mut Vec<u8>, points: &[Point]) {
    // More digits would only make the file larger.
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    for (i, (x, y)) in points.iter().enumerate() {
        put(out, &[round(*x), round(*y)], if i == 0 { "m" } else { "l" });
    }
    put(out, &[], "h");
}
