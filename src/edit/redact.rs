//! Blacking out a part of a page. What is there really leaves the file: the
//! letters, the pixels of pictures, shapes, links and what was filled in.
//!
//! Everything else on the page stays as it is. If there is anything of which it
//! is not certain what it shows and where, the whole page becomes a picture
//! instead. A picture has no secrets.

use super::{Category, NewResource, Piece, Replacement, StreamEdit, StreamEdits, assemble, free_name, put, put_name, put_pieces, put_spacing, write_page};
use crate::document::{Pdf, Resolve, name_of, num_of};
use crate::geom::{Affine, Point, Quad, quad_of};
use crate::lexer::{Token, parse};
use crate::pdfium::{Engine, Image, View};
use crate::picture::NewPicture;
use crate::scene::{Bounds, Item, Run, Scene, StreamCtx};
use anyhow::{Context, Result, ensure};
use lopdf::{Dictionary, Object, ObjectId, Stream, decode_text_string, dictionary};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

/// A letter goes if anything of its middle is covered. The rest of its box is
/// usually empty, and may reach into the line above or below.
const CORE: (f64, f64) = (0.15, 0.85);
/// Usual height of letters above and below the baseline, in parts of the size.
const HEIGHT: (f64, f64) = (-0.25, 0.95);
/// A shape with more pieces than this could be writing.
const MANY_PIECES: usize = 10;
/// Larger pictures would need too much memory.
const MAX_PIXELS: i64 = 50_000_000;
/// Pixels per point of a page that becomes a picture, and the most for one side.
const SHARPNESS: f64 = 200.0 / 72.0;
const LONGEST: f64 = 8000.0;
const MAX_DEPTH: usize = 12;

/// What the user should know after blacking something out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Redacted {
    /// The whole page had to become a picture.
    pub is_picture: bool,
    /// The title of the file or a bookmark still has some of the text.
    pub is_mentioned: bool,
}

/// Black out the area between two points, given as displayed. There must be no
/// changes that are not committed.
pub fn redact(pdf: &mut Pdf, scene: &Scene, corners: (Point, Point), engine: &Engine) -> Result<Redacted> {
    let to_page = super::from_view(scene)?;
    let mut area = Bounds::EMPTY;
    area.add(&[to_page.apply(corners.0), to_page.apply(corners.1)]);
    ensure!(area.x1 - area.x0 > 0.1 && area.y1 - area.y0 > 0.1, "This area is too small");

    let texts = covered_texts(scene, &area);
    let is_done = matches!(remove_content(pdf, scene, &area, engine), Ok(true)) && is_clean(pdf, scene.page, &area, engine);
    if !is_done {
        pdf.rollback();
    }
    remove_annotations(pdf, scene.page, &area);
    if !is_done {
        become_picture(pdf, scene, &area, engine)?;
    }
    remove_descriptions(pdf, scene.page);
    crate::form::remove_xfa(pdf);
    pdf.touch(scene.page);
    Ok(Redacted { is_picture: !is_done, is_mentioned: is_mentioned(pdf, &texts) })
}

// ---- what is covered -----------------------------------------------------

/// Whether a quad and an area have a part in common, not just an edge.
fn overlaps(quad: &Quad, area: &Bounds) -> bool {
    let normal = |a: Point, b: Point| (a.1 - b.1, b.0 - a.0);
    let axes = [(1.0, 0.0), (0.0, 1.0), normal(quad[0], quad[1]), normal(quad[1], quad[2])];
    let other = area.corners();
    axes.into_iter().filter(|a| a.0.hypot(a.1) > 1e-12).all(|axis| {
        let reach = |q: &Quad| {
            let along = q.map(|p| (p.0 * axis.0 + p.1 * axis.1) / axis.0.hypot(axis.1));
            (along.iter().copied().fold(f64::MAX, f64::min), along.iter().copied().fold(f64::MIN, f64::max))
        };
        let ((a0, a1), (b0, b1)) = (reach(quad), reach(&other));
        a0.max(b0) < a1.min(b1) - 1e-6
    })
}

fn is_inside(part: &Bounds, area: &Bounds) -> bool {
    const SLACK: f64 = 0.5;
    part.x0 > area.x0 - SLACK && part.x1 < area.x1 + SLACK && part.y0 > area.y0 - SLACK && part.y1 < area.y1 + SLACK
}

fn meets(a: &Bounds, b: &Bounds) -> bool {
    a.x0.max(b.x0) <= a.x1.min(b.x1) && a.y0.max(b.y0) <= a.y1.min(b.y1)
}

/// Also what cannot be seen: text behind a scan, or cut off.
fn all_runs(scene: &Scene) -> impl Iterator<Item = &Run> {
    scene.runs.iter().chain(&scene.scanned).chain(&scene.hidden)
}

/// Which items of a run are covered letters.
fn covered_items(scene: &Scene, run: &Run, area: &Bounds) -> Vec<bool> {
    let font = &scene.fonts[run.font];
    let (low, high) = (font.descent.max(HEIGHT.0) * run.size + run.rise, font.ascent.min(HEIGHT.1) * run.size + run.rise);
    let part = |from: f64, to: f64, k: f64| from + (to - from) * k;
    let matrix = run.matrix_at(0.0);
    let mut x = 0.0;
    let is_covered = |item: &Item| {
        let start = x;
        x += run.advance(&scene.fonts, item);
        if matches!(item, Item::Adjust(_)) {
            return false;
        }
        let (x0, x1) = if (x - start).abs() > 0.05 * run.size.abs() {
            (part(start, x, CORE.0), part(start, x, CORE.1))
        } else {
            // An accent without a width of its own is on a letter beside it.
            (start - 0.5 * run.size.abs(), start + 0.5 * run.size.abs())
        };
        overlaps(&quad_of(&matrix, x0, part(low, high, CORE.0), x1, part(low, high, CORE.1)), area)
    };
    run.items.iter().map(is_covered).collect()
}

/// The covered letters, as one text for each run.
fn covered_texts(scene: &Scene, area: &Bounds) -> Vec<String> {
    let text = |run: &Run| {
        let covered = covered_items(scene, run, area);
        let letters = run.items.iter().zip(covered).filter(|(_, is_covered)| *is_covered);
        letters.map(|(item, _)| if let Item::Glyph(c) = item { scene.fonts[run.font].text(*c) } else { "" }).collect::<String>()
    };
    all_runs(scene).map(text).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()
}

// ---- the content of the page ---------------------------------------------

/// Bytes that take the place of operators, by stream and operator.
#[derive(Default)]
struct Changes {
    ops: BTreeMap<usize, BTreeMap<usize, Vec<u8>>>,
    added: BTreeMap<usize, Vec<NewResource>>,
}

impl Changes {
    fn replace(&mut self, stream: usize, op: usize, bytes: Vec<u8>) {
        self.ops.entry(stream).or_default().insert(op, bytes);
    }

    fn edits(self) -> StreamEdits {
        let mut out = StreamEdits::new();
        for (stream, ops) in self.ops {
            let ops = ops.into_iter().map(|(op, bytes)| Replacement { op, bytes }).collect();
            out.insert(stream, StreamEdit { ops, ..StreamEdit::default() });
        }
        for (stream, added) in self.added {
            out.entry(stream).or_default().added = added;
        }
        out
    }
}

/// Take everything in the area out of the page and cover it. Returns false if
/// that is not possible for sure.
fn remove_content(pdf: &mut Pdf, scene: &Scene, area: &Bounds, engine: &Engine) -> Result<bool> {
    if !scene.complete || scene.has_unknown {
        return Ok(false);
    }
    let mut changes = Changes::default();
    for run in all_runs(scene) {
        let covered = covered_items(scene, run, area);
        if covered.contains(&true) {
            changes.replace(run.stream, run.op, without(scene, run, &covered));
        }
    }
    for (i, ctx) in scene.streams.iter().enumerate() {
        if has_telling_pattern(pdf, ctx) || !remove_paths(pdf, ctx, area, |op| changes.replace(i, op, vec![])) {
            return Ok(false);
        }
        for (op, bytes) in plain_marks(pdf, ctx) {
            changes.replace(i, op, bytes);
        }
    }
    for picture in scene.pictures.iter().chain(&scene.hidden_pictures) {
        let quad = quad_of(&picture.matrix, 0.0, 0.0, 1.0, 1.0);
        if !overlaps(&quad, area) {
            continue;
        }
        let mut all = Bounds::EMPTY;
        all.add(&quad);
        if is_inside(&all, area) {
            changes.replace(picture.stream, picture.op, vec![]);
            continue;
        }
        let ctx = &scene.streams[picture.stream];
        let Some(new) = blackened(pdf, ctx, picture.op, &picture.matrix, area, engine)? else { return Ok(false) };
        let added = changes.added.entry(picture.stream).or_default();
        let name = free_name(pdf, &ctx.resources, Category::XObject, "EdX", new, added.len());
        added.push(NewResource { category: Category::XObject, name: name.clone(), object: new });
        let mut call = vec![];
        put_name(&mut call, &name);
        call.extend_from_slice(b"Do\n");
        changes.replace(picture.stream, picture.op, call);
    }
    let (mut data, resources) = assemble(pdf, scene, changes.edits(), super::Content::Whole)?;
    data.extend_from_slice(b"q\n0 g\n");
    put(&mut data, &[area.x0, area.y0, area.x1 - area.x0, area.y1 - area.y0], "re");
    data.extend_from_slice(b"f\nQ\n");
    let resources = only_used(pdf, &data, &resources);
    write_page(pdf, scene, data, resources)?;
    Ok(true)
}

/// Look at the page again as if it had just been opened.
fn is_clean(pdf: &Pdf, page: ObjectId, area: &Bounds, engine: &Engine) -> bool {
    let scene = Scene::build(pdf, page, &engine.std_widths);
    scene.complete && !scene.has_unknown && all_runs(&scene).all(|run| !covered_items(&scene, run, area).contains(&true))
}

/// The operator that shows a run, without the covered letters.
pub(super) fn without(scene: &Scene, run: &Run, covered: &[bool]) -> Vec<u8> {
    let ctx = &scene.streams[run.stream];
    let mut out = vec![];
    // These operators do more than showing text.
    if ctx.ops[run.op].name == b"\"" {
        put_spacing(&mut out, run.spacing_in_file.unwrap_or(run.spacing()));
    }
    if matches!(&ctx.ops[run.op].name[..], b"'" | b"\"") {
        out.extend_from_slice(b"T*\n");
    }
    // One gap for all letters in a row, so that it does not tell how wide each was.
    let mut pieces: Vec<Piece> = vec![];
    let em = run.size * run.h_scale / 1000.0;
    for (item, is_covered) in run.items.iter().zip(covered) {
        let item = match item {
            Item::Glyph(_) if *is_covered && em.abs() < 1e-12 => continue,
            Item::Glyph(_) if *is_covered => Item::Adjust(-run.advance(&scene.fonts, item) / em),
            item => *item,
        };
        match (&item, pieces.last_mut()) {
            (Item::Adjust(more), Some(Piece::Original(Item::Adjust(gap)))) => *gap += more,
            _ => pieces.push(Piece::Original(item)),
        }
    }
    // Only needed if more text follows right behind it.
    let next = ctx.ops[run.op + 1..].iter().find(|o| is_text_op(&o.name));
    if !next.is_some_and(|o| matches!(&o.name[..], b"Tj" | b"TJ")) && matches!(pieces.last(), Some(Piece::Original(Item::Adjust(_)))) {
        pieces.pop();
    }
    put_pieces_if_any(&mut out, run, &pieces);
    out
}

fn put_pieces_if_any(out: &mut Vec<u8>, run: &Run, pieces: &[Piece]) {
    if pieces.is_empty() {
        return;
    }
    if run.spacing_in_file.is_some() {
        put_spacing(out, run.spacing());
    }
    put_pieces(out, run, pieces, &HashMap::new());
    if let Some(spacing) = run.spacing_in_file {
        put_spacing(out, spacing);
    }
}

/// Operators that show text or decide where the next text goes.
fn is_text_op(name: &[u8]) -> bool {
    matches!(name, b"Tj" | b"TJ" | b"'" | b"\"" | b"Td" | b"TD" | b"Tm" | b"T*" | b"BT" | b"ET")
}

/// Whether the content uses a pattern that repeats a drawing, and that drawing
/// could tell something.
fn has_telling_pattern(pdf: &Pdf, ctx: &StreamCtx) -> bool {
    ctx.ops.iter().filter(|op| matches!(&op.name[..], b"scn" | b"SCN")).any(|op| {
        let pattern = op.name_arg().and_then(|n| pdf.doc.resource(&ctx.resources, b"Pattern", n));
        // The other kind is a gradient.
        pattern.is_some_and(|p| matches!(p, Object::Stream(_)) && !is_plain(pdf, p, 0))
    })
}

/// Whether a mask that starts here is in the area and could tell something. It
/// is a drawing of its own that decides what can be seen of the page.
fn is_telling_mask(pdf: &Pdf, ctx: &StreamCtx, name: &[u8], ctm: &Affine, area: &Bounds) -> bool {
    let state = pdf.doc.resource(&ctx.resources, b"ExtGState", name).and_then(|o| pdf.doc.dict(o));
    let Some(Object::Dictionary(mask)) = state.and_then(|s| pdf.doc.look(s, b"SMask")) else { return false };
    let Some(group @ Object::Stream(form)) = pdf.doc.look(mask, b"G") else { return true };
    let matrix = pdf.doc.numbers(&form.dict, b"Matrix").map_or(Affine::IDENTITY, |[a, b, c, d, e, f]| Affine::new(a, b, c, d, e, f));
    let sides = pdf.doc.numbers(&form.dict, b"BBox");
    let is_elsewhere = sides.is_some_and(|[x0, y0, x1, y1]| !overlaps(&quad_of(&matrix.then(ctm), x0, y0, x1, y1), area));
    !is_elsewhere && !is_plain(pdf, group, 0)
}

/// Whether a drawing consists of nothing but a few areas and gradients.
fn is_plain(pdf: &Pdf, drawing: &Object, depth: usize) -> bool {
    let (Some(data), Some(dict)) = (pdf.doc.stream_data(drawing), pdf.doc.dict(drawing)) else { return false };
    let resources = pdf.doc.look(dict, b"Resources").and_then(|o| pdf.doc.dict(o));
    let has_mask = |s: &Object| pdf.doc.dict(s).and_then(|d| pdf.doc.look(d, b"SMask")).is_some_and(|m| pdf.doc.dict(m).is_some());
    let mut pieces = 0;
    parse(&data).iter().all(|op| {
        let used = |category: &[u8]| pdf.doc.resource(resources?, category, op.name_arg()?);
        match &op.name[..] {
            b"Tj" | b"TJ" | b"'" | b"\"" | b"BI" => false,
            b"Do" => used(b"XObject").is_none_or(|o| {
                let is_form = pdf.doc.dict(o).and_then(|d| name_of(pdf.doc.look(d, b"Subtype"))).as_deref() == Some("Form");
                is_form && depth < MAX_DEPTH && is_plain(pdf, o, depth + 1)
            }),
            b"gs" => !used(b"ExtGState").is_some_and(has_mask),
            b"scn" | b"SCN" => !matches!(used(b"Pattern"), Some(Object::Stream(_))),
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" => {
                pieces += 1;
                pieces <= 2 * MANY_PIECES
            }
            _ => true,
        }
    })
}

/// A part of a path that can be drawn on its own.
struct Subpath {
    ops: Range<usize>,
    area: Bounds,
    pieces: usize,
}

/// Remove the shapes in the area. Returns false if a complicated one is only
/// partly in it, or if there is a mask that could tell something.
fn remove_paths(pdf: &Pdf, ctx: &StreamCtx, area: &Bounds, mut remove: impl FnMut(usize)) -> bool {
    let mut ctm = ctx.base;
    let mut stack = vec![];
    let mut parts: Vec<Subpath> = vec![];
    let mut is_clip = false;
    for (i, op) in ctx.ops.iter().enumerate() {
        match &op.name[..] {
            b"q" => stack.push(ctm),
            b"Q" => ctm = stack.pop().unwrap_or(ctm),
            b"cm" => {
                if let Some([a, b, c, d, e, f]) = op.nums() {
                    ctm = Affine::new(a, b, c, d, e, f).then(&ctm);
                }
            }
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => {
                if parts.is_empty() || matches!(&op.name[..], b"m" | b"re") {
                    parts.push(Subpath { ops: i..i, area: Bounds::EMPTY, pieces: 0 });
                }
                let Some(part) = parts.last_mut() else { continue };
                part.ops.end = i + 1;
                part.pieces += 1;
                if op.name == b"re" {
                    if let Some([x, y, w, h]) = op.nums() {
                        part.area.add(&quad_of(&ctm, x, y, x + w, y + h));
                    }
                } else {
                    let n: Vec<f64> = op.args.iter().filter_map(Token::num).collect();
                    n.as_chunks::<2>().0.iter().for_each(|p| part.area.add(&[ctm.apply((p[0], p[1]))]));
                }
            }
            b"gs" if op.name_arg().is_some_and(|n| is_telling_mask(pdf, ctx, n, &ctm, area)) => return false,
            b"W" | b"W*" => is_clip = true,
            b"n" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                let parts = std::mem::take(&mut parts);
                let count = parts.len();
                let is_clip = std::mem::take(&mut is_clip);
                let mut removed = 0;
                for part in parts.into_iter().filter(|p| meets(&p.area, area)) {
                    let is_simple = part.pieces <= MANY_PIECES;
                    if is_inside(&part.area, area) && !is_clip {
                        part.ops.for_each(&mut remove);
                        removed += 1;
                    } else if !is_simple || is_clip && part.pieces > 6 && is_inside(&part.area, area) {
                        return false;
                    }
                }
                if removed == count && count > 0 {
                    remove(i);
                }
            }
            _ => {}
        }
    }
    true
}

/// Marks in the content can repeat the text in other words, for screen readers.
/// Only the number that links them to the structure of the file stays.
fn plain_marks(pdf: &Pdf, ctx: &StreamCtx) -> Vec<(usize, Vec<u8>)> {
    let mut out = vec![];
    for (i, op) in ctx.ops.iter().enumerate() {
        let is_mark = matches!(&op.name[..], b"BDC" | b"DP");
        let Some([Token::Name(tag), properties]) = op.args.last_chunk::<2>().filter(|_| is_mark) else { continue };
        let number = match properties {
            Token::Dict => {
                let bytes = &ctx.data[op.range.clone()];
                let at = bytes.windows(5).position(|w| w == b"/MCID").map(|at| &bytes[at + 5..]);
                let digits = at.map(|b| b.iter().skip_while(|b| b.is_ascii_whitespace()).take_while(|b| b.is_ascii_digit()));
                digits.map(|d| d.map(|b| *b as char).collect::<String>()).filter(|d| !d.is_empty())
            }
            Token::Name(name) => {
                let found = pdf.doc.resource(&ctx.resources, b"Properties", name).and_then(|o| pdf.doc.dict(o));
                // Layers have no such text, and are needed.
                let Some(dict) = found.filter(|d| DESCRIPTIONS.iter().any(|k| d.has(k))) else { continue };
                num_of(pdf.doc.look(dict, b"MCID")).map(|n| (n as i64).to_string())
            }
            _ => continue,
        };
        let mut bytes = vec![];
        put_name(&mut bytes, tag);
        let is_span = op.name == b"BDC";
        bytes.extend_from_slice(match number {
            Some(n) => format!("<</MCID {n}>> {}\n", if is_span { "BDC" } else { "DP" }),
            None => format!("{}\n", if is_span { "BMC" } else { "MP" }),
        }.as_bytes());
        out.push((i, bytes));
    }
    out
}

// ---- pictures ------------------------------------------------------------

/// A copy of a picture with the area blacked out. `None` if that is not possible.
fn blackened(pdf: &mut Pdf, ctx: &StreamCtx, op: usize, matrix: &Affine, area: &Bounds, engine: &Engine) -> Result<Option<ObjectId>> {
    let op = &ctx.ops[op];
    let Some(Object::Stream(old)) = op.name_arg().filter(|_| op.name == b"Do").and_then(|n| pdf.doc.resource(&ctx.resources, b"XObject", n)) else {
        return Ok(None);
    };
    let old = old.clone();
    let is_set = |key: &[u8]| pdf.doc.look(&old.dict, key).is_some_and(|o| num_of(Some(o)) != Some(0.0));
    if is_set(b"Mask") || is_set(b"SMaskInData") {
        return Ok(None);
    }
    let is_stencil = matches!(pdf.doc.look(&old.dict, b"ImageMask"), Some(Object::Boolean(true)));
    let layer = old.dict.get(b"OC").ok().cloned();
    let alpha = match pdf.doc.look(&old.dict, b"SMask") {
        Some(Object::Stream(s)) if s.dict.has(b"Matte") => return Ok(None),
        Some(Object::Stream(s)) => Some(s.clone()),
        _ => None,
    };
    let Some(mut image) = pixels(pdf, old, engine)? else { return Ok(None) };
    let alpha = match alpha {
        Some(alpha) => {
            // Its shape can tell as much as the picture itself.
            let Some(mut alpha) = pixels(pdf, alpha, engine)? else { return Ok(None) };
            paint(&mut alpha, matrix, area, 255)?;
            let gray = alpha.rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
            Some(pdf.add(gray_image(alpha.size, gray)))
        }
        None => None,
    };
    if is_stencil {
        // Paper where nothing is painted.
        paint(&mut image, matrix, area, 255)?;
        let mut stencil = stencil(&image);
        if let Some(layer) = layer {
            stencil.dict.set("OC", layer);
        }
        return Ok(Some(pdf.add(stencil)));
    }
    paint(&mut image, matrix, area, 0)?;
    let id = NewPicture::drawn(image)?.store(pdf);
    if let Some(Object::Stream(new)) = pdf.doc.objects.get(&id) {
        let mut new = new.clone();
        if let Some(alpha) = alpha {
            new.dict.set("SMask", alpha);
        }
        if let Some(layer) = layer {
            new.dict.set("OC", layer);
        }
        pdf.set(id, new);
    }
    Ok(Some(id))
}

/// The pixels of a picture, without its transparency. PDFium draws it on a page
/// of just its size, so that every kind of picture works.
fn pixels(pdf: &mut Pdf, mut picture: Stream, engine: &Engine) -> Result<Option<Image>> {
    let side = |key: &[u8]| num_of(pdf.doc.look(&picture.dict, key)).unwrap_or(0.0) as i64;
    let (width, height) = (side(b"Width"), side(b"Height"));
    if width < 1 || height < 1 || width.saturating_mul(height) > MAX_PIXELS {
        return Ok(None);
    }
    for key in [&b"SMask"[..], b"OC", b"Metadata", b"Alternates"] {
        picture.dict.remove(key);
    }
    // Nothing refers to these two later, so they never get into a file.
    let picture = pdf.add(picture);
    let content = pdf.add(Stream::new(Dictionary::new(), format!("0 g {width} 0 0 {height} 0 0 cm /Im Do").into_bytes()));
    let page = pdf.add(dictionary! {
        "Type" => "Page", "Contents" => content,
        "MediaBox" => [0, 0, width, height].map(Object::from).to_vec(),
        "Resources" => dictionary! { "XObject" => dictionary! { "Im" => picture } },
    });
    let bytes = pdf.single_page(page);
    let view = View { page_px: [width as f32, height as f32], origin: [0.0; 2], size: [width as u32, height as u32] };
    engine.run(move |p| p.render(&bytes, 0, view)).map(Some)
}

/// Give all pixels in the area the same value. `matrix` is the place of the
/// picture on the page.
fn paint(image: &mut Image, matrix: &Affine, area: &Bounds, value: u8) -> Result<()> {
    let [width, height] = image.size.map(|v| v as usize);
    let (w, h) = (width as f64, height as f64);
    // From pixels, counted from the top left, to the page.
    let to_page = Affine::new(1.0 / w, 0.0, 0.0, -1.0 / h, 0.0, 1.0).then(matrix);
    let inverse = to_page.invert().context("This picture is too flat")?;
    let corners = area.corners().map(|p| inverse.apply(p));
    let range = |side: fn(&Point) -> f64, end: usize| {
        let all = corners.iter().map(side);
        let (low, high) = (all.clone().fold(f64::MAX, f64::min), all.fold(f64::MIN, f64::max));
        ((low.floor() - 1.0).max(0.0) as usize).min(end)..((high.ceil() + 1.0).max(0.0) as usize).min(end)
    };
    // Also pixels that are only partly in it.
    for y in range(|p| p.1, height) {
        for x in range(|p| p.0, width) {
            let (x0, y0) = (x as f64, y as f64);
            if overlaps(&quad_of(&to_page, x0, y0, x0 + 1.0, y0 + 1.0), area) {
                image.rgba[(y * width + x) * 4..][..3].fill(value);
            }
        }
    }
    Ok(())
}

fn gray_image([width, height]: [u32; 2], data: Vec<u8>) -> Stream {
    let dict = dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => width as i64, "Height" => height as i64,
        "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray",
    };
    let mut out = Stream::new(dict, data);
    let _ = out.compress();
    out
}

/// A picture that only says where the current color goes: one bit for each
/// pixel, and 0 is where it is painted.
fn stencil(image: &Image) -> Stream {
    let [width, height] = image.size.map(|v| v as usize);
    let mut data = vec![];
    for row in image.rgba.as_chunks::<4>().0.chunks(width) {
        for bits in row.chunks(8) {
            data.push(bits.iter().enumerate().fold(0, |byte, (i, p)| byte | (u8::from(p[0] > 127) << (7 - i))));
        }
    }
    let dict = dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => width as i64, "Height" => height as i64,
        "BitsPerComponent" => 1, "ImageMask" => true,
    };
    let mut out = Stream::new(dict, data);
    let _ = out.compress();
    out
}

/// Replace all that is on the page by a picture of it.
fn become_picture(pdf: &mut Pdf, scene: &Scene, area: &Bounds, engine: &Engine) -> Result<()> {
    let page = pdf.page_dict(scene.page).clone();
    // Links and the like stay what they are and are not in the picture.
    let mut bare = page.clone();
    bare.remove(b"Annots");
    pdf.set(scene.page, bare);
    let bytes = pdf.single_page(scene.page);
    let (width, height) = scene.page_box.size();
    let scale = SHARPNESS.min(LONGEST / width.max(height));
    let size = [width, height].map(|v| ((v * scale).round() as u32).max(1));
    let view = View { page_px: size.map(|v| v as f32), origin: [0.0; 2], size };
    let mut image = engine.run(move |p| p.render(&bytes, 0, view)).context("This part could not be blacked out")?;
    // The picture covers the page as it is displayed.
    let place = Affine::new(width, 0.0, 0.0, -height, 0.0, height).then(&super::from_view(scene)?);
    paint(&mut image, &place, area, 0)?;
    let picture = NewPicture::drawn(image)?.store(pdf);
    let mut data = b"q\n".to_vec();
    super::put_matrix(&mut data, &place, "cm");
    data.extend_from_slice(b"/Im Do\nQ\n");
    let mut content = Stream::new(Dictionary::new(), data);
    let _ = content.compress();
    let content = pdf.add(content);
    let mut page = page;
    page.set("Contents", content);
    page.set("Resources", dictionary! { "XObject" => dictionary! { "Im" => picture } });
    pdf.set(scene.page, page);
    Ok(())
}

// ---- what is left behind -------------------------------------------------

/// The resources of a page without the pictures and forms that its content does not use.
pub(super) fn only_used(pdf: &mut Pdf, data: &[u8], resources: &Dictionary) -> Dictionary {
    Pruner { copies: HashMap::new() }.resources(pdf, data, resources, 0)
}

/// Resources are only a list of what could be used. The pictures and forms from
/// before would stay in the file, just because they are still on it.
struct Pruner {
    copies: HashMap<ObjectId, ObjectId>,
}

impl Pruner {
    /// The resources of some content, with nothing but what it uses.
    fn resources(&mut self, pdf: &mut Pdf, data: &[u8], resources: &Dictionary, depth: usize) -> Dictionary {
        let mut out = resources.clone();
        let mut kept: HashMap<&str, Dictionary> = HashMap::from([("XObject", Dictionary::new()), ("Properties", Dictionary::new())]);
        for (category, name) in all_used(pdf, data, resources) {
            if !kept.contains_key(category) {
                continue;
            }
            let all = pdf.doc.look(resources, category.as_bytes()).and_then(|o| pdf.doc.dict(o));
            let Some(mut entry) = all.and_then(|d| d.get(&name).ok()).cloned() else { continue };
            if let (Ok(id), Some(form)) = (entry.as_reference(), form_of(pdf, &entry).cloned()) {
                entry = self.form(pdf, id, form, depth + 1).into();
            }
            if let Some(kept) = kept.get_mut(category) {
                kept.set(name, entry);
            }
        }
        for (category, kept) in kept {
            if kept.is_empty() {
                out.remove(category.as_bytes());
            } else {
                out.set(category, kept);
            }
        }
        out
    }

    fn form(&mut self, pdf: &mut Pdf, id: ObjectId, mut form: Stream, depth: usize) -> ObjectId {
        if let Some(copy) = self.copies.get(&id) {
            return *copy;
        }
        if depth > MAX_DEPTH {
            return id;
        }
        let before = form.dict.clone();
        for key in PRIVATE {
            form.dict.remove(key);
        }
        let own = pdf.doc.look(&form.dict, b"Resources").and_then(|o| pdf.doc.dict(o)).cloned();
        if let Some(own) = own {
            let data = pdf.doc.stream_data(&Object::Reference(id)).unwrap_or_default();
            let pruned = self.resources(pdf, &data, &own, depth);
            if pruned != own {
                form.dict.set("Resources", pruned);
            }
        }
        let copy = if form.dict == before { id } else { pdf.add(form) };
        self.copies.insert(id, copy);
        copy
    }
}

/// The resources of some content without what a change took out of it: pictures, forms and
/// fonts that were added for text. The old ones would stay in the file with every change, and
/// it would get larger each time it is saved.
pub(super) fn without_unused(pdf: &Pdf, data: &[u8], resources: Dictionary) -> Dictionary {
    let entries = |category: &[u8]| pdf.doc.look(&resources, category).and_then(|o| pdf.doc.dict(o));
    // The letters of such a font are drawn with the resources of the page.
    let is_drawn = |font: &Dictionary| name_of(pdf.doc.look(font, b"Subtype")).as_deref() == Some("Type3") && !font.has(b"Resources");
    if entries(b"Font").is_some_and(|all| all.iter().filter_map(|(_, o)| pdf.doc.dict(o)).any(is_drawn)) {
        return resources;
    }
    let used = all_used(pdf, data, &resources);
    let mut out = resources.clone();
    for category in ["XObject", "Font"] {
        let Some(all) = entries(category.as_bytes()) else { continue };
        // Fields and notes may use the other fonts of the page.
        let is_needed = |name: &[u8]| used.contains(&(category, name.to_vec())) || category == "Font" && !name.starts_with(b"EdF");
        if !all.iter().all(|(name, _)| is_needed(name)) {
            let kept = all.iter().filter(|(name, _)| is_needed(name)).map(|(name, o)| (name.clone(), o.clone()));
            out.set(category, kept.collect::<Dictionary>());
        }
    }
    out
}

/// Content that no longer names fonts for added text if nothing is written in them, such as
/// after deleting what was typed. Else, they would stay in the file for good, and each time it
/// is opened and changed again, there could be another one.
pub(super) fn without_idle_fonts(mut data: Vec<u8>) -> Vec<u8> {
    let ops = parse(&data);
    let is_text = |t: &Token| matches!(t, Token::Str(s) if !s.is_empty());
    // Where the current font was set, also for the states that were put aside.
    let (mut current, mut states) = (None, vec![]);
    let mut live = HashSet::new();
    for (i, op) in ops.iter().enumerate() {
        let writes = match &op.name[..] {
            b"Tf" => {
                current = Some(i);
                false
            }
            b"q" => {
                states.push(current);
                false
            }
            b"Q" => {
                current = states.pop().unwrap_or(current);
                false
            }
            b"Tj" | b"'" | b"\"" => op.args.iter().any(is_text),
            b"TJ" => op.args.iter().any(|t| matches!(t, Token::Array(a) if a.iter().any(is_text))),
            // A form begins with the font of its surroundings.
            b"Do" => true,
            _ => false,
        };
        live.extend(current.filter(|_| writes));
    }
    let added = |i: usize| ops[i].name_arg().filter(|n| ops[i].name == b"Tf" && n.starts_with(b"EdF"));
    let kept: HashSet<&[u8]> = live.iter().filter_map(|i| added(*i)).collect();
    // The size still counts for gaps, so only the name changes, to that of a font which stays.
    let Some(other) = kept.iter().min() else { return data };
    let idle = (0..ops.len()).rev().filter_map(|i| Some((&ops[i], added(i)?))).filter(|(_, name)| !kept.contains(name));
    for (op, name) in idle {
        let Some(at) = data[op.range.clone()].windows(name.len()).position(|w| w == name) else { continue };
        let start = op.range.start + at;
        data.splice(start..start + name.len(), other.iter().copied());
    }
    data
}

/// The resources that some content uses, with those of forms that have none of their own and
/// use the ones of their surroundings.
fn all_used(pdf: &Pdf, data: &[u8], resources: &Dictionary) -> HashSet<(&'static str, Vec<u8>)> {
    let mut todo = used_names(data);
    let mut used = HashSet::new();
    while let Some((category, name)) = todo.pop() {
        if used.contains(&(category, name.clone())) {
            continue;
        }
        if category == "XObject"
            && let Some(entry) = pdf.doc.resource(resources, b"XObject", &name)
            && form_of(pdf, entry).is_some_and(|form| !form.dict.has(b"Resources"))
        {
            todo.extend(used_names(&pdf.doc.stream_data(entry).unwrap_or_default()));
        }
        used.insert((category, name));
    }
    used
}

fn form_of<'a>(pdf: &'a Pdf, entry: &'a Object) -> Option<&'a Stream> {
    let Object::Stream(s) = pdf.doc.deref(entry) else { return None };
    (name_of(pdf.doc.look(&s.dict, b"Subtype")).as_deref() == Some("Form")).then_some(s)
}

/// The resources that some content uses: their category and name. Things of different
/// categories can have the same name.
pub(super) fn used_names(data: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    let used = |op: crate::lexer::Op| {
        let (category, args) = match &op.name[..] {
            b"Do" => ("XObject", &op.args[..]),
            b"Tf" => ("Font", &op.args[..]),
            b"gs" => ("ExtGState", &op.args[..]),
            // A picture in the content can have a color space with a name, too.
            b"cs" | b"CS" | b"BI" => ("ColorSpace", &op.args[..]),
            b"scn" | b"SCN" => ("Pattern", &op.args[..]),
            b"sh" => ("Shading", &op.args[..]),
            // The first name says what the mark is for.
            b"BDC" | b"DP" => ("Properties", &op.args[op.args.len().saturating_sub(1)..]),
            _ => return vec![],
        };
        let name = |t: &Token| if let Token::Name(n) = t { Some((category, n.clone())) } else { None };
        args.iter().filter_map(name).collect()
    };
    parse(data).into_iter().flat_map(used).collect()
}

/// Copies of the content for other programs, small pictures of the page, and
/// notes about it.
const PRIVATE: [&[u8]; 3] = [b"PieceInfo", b"Thumb", b"Metadata"];
/// What parts of the page say, for screen readers.
const DESCRIPTIONS: [&[u8]; 4] = [b"ActualText", b"Alt", b"E", b"T"];

/// Links, notes and fields in the area. They are emptied, because other parts
/// of the file may still refer to them.
fn remove_annotations(pdf: &mut Pdf, page: ObjectId, area: &Bounds) {
    let mut dict = pdf.page_dict(page).clone();
    for key in PRIVATE {
        dict.remove(key);
    }
    let all = pdf.doc.look(&dict, b"Annots").and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
    let is_covered = |o: &Object| {
        let rect = pdf.doc.dict(o).and_then(|d| pdf.doc.numbers(d, b"Rect"));
        let Some([x0, y0, x1, y1]) = rect else { return false };
        let mut b = Bounds::EMPTY;
        b.add(&[(x0, y0), (x1, y1)]);
        meets(&b, area)
    };
    let (gone, mut stay): (Vec<Object>, Vec<Object>) = all.into_iter().partition(is_covered);
    for id in gone.iter().filter_map(|o| o.as_reference().ok()) {
        let Some(old) = pdf.doc.objects.get(&id).and_then(|o| o.as_dict().ok()).cloned() else { continue };
        // The window of a note has its text, too.
        if let Ok(popup) = old.get(b"Popup").and_then(|p| p.as_reference()) {
            stay.retain(|o| o.as_reference().ok() != Some(popup));
            pdf.set(popup, Object::Null);
        }
        crate::form::remove(pdf, id);
    }
    if stay.is_empty() {
        dict.remove(b"Annots");
    } else {
        dict.set("Annots", stay);
    }
    pdf.set(page, dict);
}

/// The structure of the file, for screen readers, can repeat the text of a page.
fn remove_descriptions(pdf: &mut Pdf, page: ObjectId) {
    let is_elsewhere = |d: &Dictionary| d.get(b"Pg").and_then(|p| p.as_reference()).is_ok_and(|p| p != page);
    let parts = pdf.doc.objects.iter().filter(|(_, o)| o.as_dict().is_ok_and(|d| is_part(d) && !is_elsewhere(d)));
    let parts: Vec<ObjectId> = parts.map(|(id, _)| *id).collect();
    parts.into_iter().for_each(|id| remove_description(pdf, id));
}

/// Whether this is a part of the structure, such as a heading or a picture.
fn is_part(d: &Dictionary) -> bool {
    d.has(b"S") && d.has(b"P") && !d.has(b"Rect")
}

fn remove_description(pdf: &mut Pdf, part: ObjectId) {
    let Some(old) = pdf.doc.objects.get(&part).and_then(|o| o.as_dict().ok()) else { return };
    let mut new = old.clone();
    describe_nothing(&mut new, 0);
    if new != *old {
        pdf.set(part, new);
    }
}

fn describe_nothing(part: &mut Dictionary, depth: usize) {
    for key in DESCRIPTIONS {
        part.remove(key);
    }
    // Smaller parts can be right inside of it.
    match part.get_mut(b"K") {
        Ok(Object::Dictionary(kid)) if depth < MAX_DEPTH => describe_nothing(kid, depth + 1),
        Ok(Object::Array(kids)) if depth < MAX_DEPTH => {
            for kid in kids {
                if let Object::Dictionary(kid) = kid {
                    describe_nothing(kid, depth + 1);
                }
            }
        }
        _ => {}
    }
}

/// Remove what the rest of the file still says about pages that were just
/// deleted: what was filled in or noted there, and descriptions.
pub(crate) fn forget_pages(pdf: &mut Pdf, deleted: &HashSet<ObjectId>) {
    // Damaged files use the same ones on several pages.
    let stay: HashSet<ObjectId> = pdf.pages().iter().flat_map(|p| annotations(pdf, *p)).collect();
    let gone: Vec<ObjectId> = deleted.iter().flat_map(|p| annotations(pdf, *p)).filter(|id| !stay.contains(id)).collect();
    gone.into_iter().for_each(|id| crate::form::remove(pdf, id));
    crate::form::remove_xfa(pdf);
    parts_without_page(pdf).into_iter().for_each(|id| remove_description(pdf, id));
}

fn annotations(pdf: &Pdf, page: ObjectId) -> Vec<ObjectId> {
    let all = pdf.doc.look(pdf.page_dict(page), b"Annots").and_then(|o| o.as_array().ok());
    all.into_iter().flatten().filter_map(|o| o.as_reference().ok()).collect()
}

/// The parts of the structure that only describe pages that are not there any
/// more. A chapter that goes on on another page is none of them.
fn parts_without_page(pdf: &Pdf) -> Vec<ObjectId> {
    let pages: HashSet<ObjectId> = pdf.pages().iter().copied().collect();
    let (mut present, mut missing) = (HashSet::new(), HashSet::new());
    for (id, object) in &pdf.doc.objects {
        let Some(part) = object.as_dict().ok().filter(|d| is_part(d)) else { continue };
        for page in linked_pages(pdf, part) {
            let found = if pages.contains(&page) { &mut present } else { &mut missing };
            // What contains this part is about the page as well.
            let mut next = Some(*id);
            while let Some(id) = next.filter(|id| found.insert(*id)) {
                let around = pdf.doc.objects.get(&id).and_then(|o| o.as_dict().ok());
                next = around.and_then(|d| d.get(b"P").and_then(|p| p.as_reference()).ok());
            }
        }
    }
    missing.difference(&present).copied().collect()
}

/// The pages that a part of the structure, and what is right inside of it, are
/// linked to.
fn linked_pages(pdf: &Pdf, part: &Dictionary) -> Vec<ObjectId> {
    let kids = match pdf.doc.look(part, b"K") {
        Some(Object::Array(kids)) => &kids[..],
        Some(kid) => std::slice::from_ref(kid),
        None => &[],
    };
    let kids = kids.iter().filter_map(|kid| pdf.doc.deref(kid).as_dict().ok());
    std::iter::once(part).chain(kids).filter_map(|d| d.get(b"Pg").and_then(|p| p.as_reference()).ok()).collect()
}

/// Whether the title of the file or a bookmark has some of these texts.
fn is_mentioned(pdf: &Pdf, texts: &[String]) -> bool {
    let texts: Vec<String> = texts.iter().filter(|t| t.chars().count() > 3).map(|t| t.to_lowercase()).collect();
    let has_text = |s: &str| {
        let s = s.to_lowercase();
        texts.iter().any(|t| s.contains(t))
    };
    let mentions = |d: &Dictionary| {
        let keys = [&b"Title"[..], b"Subject", b"Keywords", b"Author"];
        keys.iter().filter_map(|k| pdf.doc.look(d, k)).any(|o| decode_text_string(o).is_ok_and(|s| has_text(&s)))
    };
    pdf.doc.objects.values().any(|o| match o {
        Object::Dictionary(d) => mentions(d),
        Object::Stream(s) if name_of(s.dict.get(b"Type").ok()).as_deref() == Some("Metadata") => {
            pdf.doc.stream_data(o).is_some_and(|d| has_text(&String::from_utf8_lossy(&d)))
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turned_quads_overlap_only_where_they_are() {
        let area = Bounds { x0: 0.0, y0: 0.0, x1: 10.0, y1: 10.0 };
        let square = |m: &Affine| quad_of(m, 0.0, 0.0, 4.0, 4.0);
        assert!(overlaps(&square(&Affine::translate(9.0, 9.0)), &area));
        assert!(!overlaps(&square(&Affine::translate(10.0, 3.0)), &area), "it only touches the edge");
        // The box around it would be in the area, but not the square itself.
        let turned = Affine::rotate_deg(45.0).then(&Affine::translate(11.0, 9.0));
        assert!(!overlaps(&square(&turned), &area));
        assert!(overlaps(&square(&Affine::rotate_deg(45.0).then(&Affine::translate(10.0, 5.0))), &area));
        // The area is thinner than the square.
        assert!(overlaps(&square(&Affine::IDENTITY), &Bounds { x0: -5.0, y0: 1.0, x1: 9.0, y1: 1.1 }));
    }
}
