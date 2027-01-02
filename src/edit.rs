//! Editing by surgery: replaces the operators that draw the selected element
//! and restores the graphics state behind them, leaving all other bytes alone.

mod backdrop;
mod draw;
mod excerpt;
mod redact;
mod scan;

use crate::document::{PageBox, PageSize, Pdf, Resolve, num_of};
use crate::flow::{
    Flow, Joint, OUTER, Segment, Shift, TextLook, Word, WordAt, is_break, is_wrapped, joined, last_line, look_of, spread,
    unit_text, usual_text, visible_units, word_of,
};
use crate::font::{Code, Font, Style, UNKNOWN};
use crate::geom::{Affine, Point, Quad, quad_center, quad_contains, quad_of};
use crate::group::{Group, picture_area};
use crate::lexer::{Op, Token, fmt_num, parse};
use crate::ocr;
use crate::picture::NewPicture;
use crate::room::{self, Element, Plan, Room, Sheet};
use crate::scene::{
    BOX_MARK, BREAK_MARK, Bounds, Item, Line, OpRef, Picture, Place, Rgb, Run, SCAN_MARK, Scene, Selection, StreamCtx, TextBox, Unit,
    WORD_MARK,
};
use crate::shape::{Shape, Style as Look, order};
use anyhow::{Context, Result, bail};
pub use backdrop::Backdrop;
pub use draw::{Mark, NewShape, add_shape, mark_text, marks_on, unmark_text};
pub use excerpt::{Excerpt, new_lines};
pub(crate) use redact::forget_pages;
pub use redact::{Redacted, redact};
pub use scan::{Shown, TracedLine, TracedPage, add_traced, page_without_text, put_traced, sharpness, trace_line, trace_page};
use lopdf::{Dictionary, Object, ObjectId, Stream, dictionary};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

/// Side effects of a text edit that the user should know about.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Notes {
    /// Stand-in font used for letters missing from the original font.
    pub substitute: Option<String>,
    /// Font that was chosen, but cannot draw all words. Those keep theirs.
    pub lacking: Option<String>,
    /// Characters that no available font can draw; they were left out.
    pub missing: Vec<char>,
    /// The text is now larger than the box or table around it.
    pub leaves_box: bool,
}

/// Result of retyping text.
#[derive(Debug, Default, Clone)]
pub struct Retyped {
    pub notes: Notes,
    /// Where a text cursor goes: in front of every character of the new text
    /// and behind the last one, in points along the line's baseline.
    pub carets: Vec<f64>,
    /// How far it leans to the right at each of these places, see [`Font::slant`].
    pub slants: Vec<f64>,
}

/// Result of typing in lines that can break.
#[derive(Debug, Default, Clone)]
pub struct Typed {
    pub notes: Notes,
    /// Like [`Retyped::carets`], but with the height above the baseline of the
    /// first line. They go on below the end of the page, see `cuts`.
    pub carets: Vec<Point>,
    /// Like [`Retyped::slants`].
    pub slants: Vec<f64>,
    /// Pages that the end of the text is on, from top to bottom.
    pub cuts: Vec<Cut>,
    /// Pages that had to be added.
    pub new_pages: usize,
}

/// Text at this height or lower is on another page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut {
    pub page: ObjectId,
    pub height: f64,
    /// How much higher it is there.
    pub lift: f64,
}

/// Move, rotate or scale the selection. `m` works in page space. What was recognized in a
/// scan goes along with it.
pub fn transform(pdf: &mut Pdf, scene: &Scene, sel: &Selection, m: &Affine) -> Result<()> {
    let moved = |group: &Group| {
        let mut edit = PageEdit::of_group(scene, group, *m, 0);
        edit.move_recognized(scene, &group.pictures, *m);
        edit
    };
    match sel {
        Selection::Picture(i) => moved(&Group { pictures: vec![*i], ..Group::default() }).write(pdf, scene),
        Selection::Drawing(all) => reshape(pdf, scene, all, m, &Look::default()),
        Selection::Group(group) => moved(group).write(pdf, scene),
        _ => restyle(pdf, scene, &scene.parts(sel), Clips::Leave, |p| p.transform = Some(*m)),
    }
}

/// Move, turn or stretch a line, box or other shape, and change its look. Unlike
/// a picture, its lines keep their thickness.
pub fn reshape(pdf: &mut Pdf, scene: &Scene, drawings: &[usize], m: &Affine, look: &Look) -> Result<()> {
    let from = Shape::of(scene, drawings).context(NO_SHAPE)?;
    let to = from.changed(m, look.thickness);
    let area = from.transform_to(&to).context(NO_SHAPE)?;
    let stream = scene.drawings[drawings[0]].stream;
    let ctx = &scene.streams[stream];
    let mut walk = Walk::new(ctx, &scene.page_box);
    let mut ops = vec![];
    let mut all: Vec<_> = drawings.iter().map(|i| &scene.drawings[*i]).filter(|d| d.stream == stream).collect();
    all.sort_by_key(|d| d.ops.start);
    for d in all {
        let paint = d.paint.as_ref().context(NO_SHAPE)?;
        let state = walk.to(d.ops.start);
        let ctm = state.ctm.then(&ctx.base);
        let mut style = vec![];
        for (color, op) in [(look.fill.filter(|_| paint.fill.is_some()), "rg"), (look.stroke.filter(|_| paint.stroke.is_some()), "RG")] {
            if let Some(c) = color {
                put(&mut style, &c.map(f64::from), op);
            }
        }
        if let (Some(old), Some(new), Some(_)) = (from.thickness, to.thickness, paint.stroke)
            && (old - new).abs() > 1e-6
        {
            put(&mut style, &[new / ctm.det().abs().sqrt().max(1e-9)], "w");
        }
        let path = moved_path(&ctx.ops[d.ops.clone()], &ctm, |p| from.follow(&to, p)).context(NO_SHAPE)?;
        let mut out = vec![];
        if let Some(level) = state.outermost_clip() {
            // As with pictures, the clip goes along. The path itself is already
            // where it should be.
            let outside = state.levels[level].start.then(&ctx.base);
            state.leave(&mut out, level);
            out.extend_from_slice(b"q\n");
            put_matrix(&mut out, &area.in_space(&outside).context(NO_SHAPE)?, "cm");
            state.replay(&mut out, ctx, level.., Replay::Everything);
            put_matrix(&mut out, &area.invert().and_then(|m| m.in_space(&ctm)).context(NO_SHAPE)?, "cm");
            out.extend(style);
            out.extend(path);
            out.extend_from_slice(b"Q\n");
            state.reenter(&mut out, ctx, level);
        } else if style.is_empty() {
            out = path;
        } else {
            out.extend_from_slice(b"q\n");
            out.extend(style);
            out.extend(path);
            out.extend_from_slice(b"Q\n");
        }
        ops.push(Replacement { op: d.ops.start, bytes: out });
        ops.extend((d.ops.start + 1..d.ops.end).map(Replacement::removed));
    }
    write_stream(pdf, scene, stream, ops, vec![])
}

const NO_SHAPE: &str = "This shape cannot be changed";

/// The same path with all its points moved in page space.
fn moved_path(ops: &[Op], ctm: &Affine, to: impl Fn(Point) -> Point) -> Option<Vec<u8>> {
    let inverse = ctm.invert()?;
    let moved = |p| inverse.apply(to(ctm.apply(p)));
    let mut out = vec![];
    for op in ops {
        let name = std::str::from_utf8(&op.name).ok()?;
        match name {
            "m" | "l" | "c" | "v" | "y" => {
                let n: Vec<f64> = op.args.iter().filter_map(Token::num).collect();
                let points = n.as_chunks::<2>().0.iter().map(|p| moved((p[0], p[1])));
                put(&mut out, &points.flat_map(|p| [p.0, p.1]).collect::<Vec<_>>(), name);
            }
            "re" => {
                let [x, y, w, h] = op.nums()?;
                let q = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(moved);
                let is_same = |a: f64, b: f64| (a - b).abs() < 1e-6;
                if is_same(q[0].1, q[1].1) && is_same(q[0].0, q[3].0) {
                    put(&mut out, &[q[0].0, q[0].1, q[2].0 - q[0].0, q[2].1 - q[0].1], "re");
                } else {
                    for (p, op) in q.iter().zip(["m", "l", "l", "l"]) {
                        put(&mut out, &[p.0, p.1], op);
                    }
                    put(&mut out, &[], "h");
                }
            }
            _ => put(&mut out, &[], name),
        }
    }
    Some(out)
}

/// Only for text; shapes have more than one color, see [`reshape`].
pub fn set_color(pdf: &mut Pdf, scene: &Scene, sel: &Selection, c: Rgb) -> Result<()> {
    restyle(pdf, scene, &scene.parts(sel), Clips::Keep, |p| p.color = Some(c))
}

pub fn delete(pdf: &mut Pdf, scene: &Scene, sel: &Selection) -> Result<()> {
    match sel {
        Selection::Picture(i) => {
            let pic = &scene.pictures[*i];
            write_stream(pdf, scene, pic.stream, vec![Replacement::removed(pic.op)], vec![])
        }
        Selection::Drawing(all) => {
            let Some(stream) = all.first().map(|i| scene.drawings[*i].stream) else { return Ok(()) };
            let own = all.iter().map(|i| &scene.drawings[*i]).filter(|d| d.stream == stream);
            let ops = own.flat_map(|d| d.ops.clone()).map(Replacement::removed).collect();
            write_stream(pdf, scene, stream, ops, vec![])
        }
        // As if it went to another page.
        Selection::Group(group) => PageEdit::of_group(scene, group, Affine::IDENTITY, 1).write(pdf, scene),
        Selection::Paragraph(lines) => {
            let runs = lines.iter().flat_map(|l| &scene.lines[*l].runs);
            let out = PageEdit { runs: runs.map(|r| (*r, vec![])).collect(), ..PageEdit::default() };
            out.write(pdf, scene)
        }
        Selection::Text { line, units } => {
            // Deleting a word also takes one of the two spaces around it.
            let all = &scene.lines[*line].units;
            let flow = Flow::of(scene, *line).with_columns(scene);
            let columns = flow.columns_of(0);
            let space = |i: Option<usize>| i.and_then(|i| all.get(i)).is_none_or(|u| u.is_space());
            let mut units = units.clone();
            if !all[units.clone()].iter().any(|u| u.is_space())
                && space(units.start.checked_sub(1))
                && space(Some(units.end))
            {
                if units.end < all.len() && !columns.contains(&units.end) {
                    units.end += 1;
                } else if units.start > 0 && !columns.contains(&(units.start - 1)) {
                    units.start -= 1;
                }
            }
            if columns.is_empty() || units == (0..all.len()) {
                return replace_text(pdf, scene, *line, &units, "").map(|_| ());
            }
            // The other columns of a table stay where they are.
            let count = |units: Range<usize>| scene.text(*line, units).chars().count();
            let gone = count(0..units.start)..count(0..units.end);
            let mut segments = flow.segments(scene);
            let rest = segments[0].text.chars().enumerate().filter(|(i, _)| !gone.contains(i));
            segments[0].text = rest.map(|(_, c)| c).collect();
            retype(pdf, scene, &flow, &segments, &Format::default(), None).map(|_| ())
        }
    }
}

/// What a new line spacing does to the page around the text.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Spaced {
    /// The text is now larger than the box or table around it.
    pub leaves_box: bool,
    /// Pages that had to be added.
    pub new_pages: usize,
}

/// Make the gaps between some lines larger or smaller by a factor. The first
/// line stays. With a `room`, everything below makes way.
pub fn set_spacing(pdf: &mut Pdf, scene: &Scene, lines: &[usize], factor: f64, room: Option<&Room>) -> Result<Spaced> {
    let frame = scene.lines[lines[0]].frame;
    let inverse = frame.invert().context("This text cannot be changed")?;
    let ups = spread(scene, lines, factor);
    let mut now = vec![];
    let mut area = Bounds::EMPTY;
    for (l, up) in lines.iter().zip(&ups) {
        let line = &scene.lines[*l];
        now.push(inverse.apply((line.frame.e, line.frame.f)).1 + up);
        let (x0, x1) = line.extent(&(0..line.units.len()));
        area.add(&quad_of(&line.frame, x0, 0.0, x1, line.size).map(|p| inverse.apply(p)));
    }
    let plan = room.map(|r| r.plan(&now, (area.x0, area.x1))).unwrap_or_default();
    let mut out = PageEdit::default();
    // With other gaps, lines that end early would not be recognized any more.
    let flow = Flow::whole(scene, lines);
    for (nth, ((l, up), y)) in lines.iter().zip(ups).zip(now).enumerate() {
        let (sheet, lift) = plan.sheet_of(y);
        if sheet == 0 && up.abs() < 1e-6 {
            continue;
        }
        let (dx, dy) = frame.apply_vec((0.0, up + lift));
        let breaks = (nth > 0).then(|| flow.breaks(nth));
        out.move_line(scene, *l, Affine::translate(dx, dy), sheet, breaks);
    }
    let mut result = Spaced { leaves_box: plan.leaves_box, new_pages: 0 };
    if plan == Plan::default() {
        out.write(pdf, scene)?;
    } else {
        let next = room.and_then(|r| r.next.as_deref());
        result.new_pages = write_plan(pdf, scene, out, &plan, next, &frame, None)?.new;
    }
    Ok(result)
}

/// Replace a range of a line. Glyphs that stay the same are kept as they are,
/// with their font and kerning; whatever follows on the line moves along.
pub fn replace_text(
    pdf: &mut Pdf,
    scene: &Scene,
    line_index: usize,
    range: &Range<usize>,
    new: &str,
) -> Result<Retyped> {
    let hunks = diff(&scene.lines[line_index], range, new, &[]);
    let (runs, result) = plan(pdf, scene, line_index, range, hunks, &|_| None, None)?;
    let frame = &scene.lines[line_index].frame;
    let mut out = PageEdit::default();
    for r in runs.into_iter().filter(|r| r.touched || r.moved.abs() > 1e-6) {
        let dir = frame.apply_vec((r.moved, 0.0));
        let transform = (r.moved.abs() > 1e-6).then(|| Affine::translate(dir.0, dir.1));
        out.runs.push((r.run, vec![Part { items: r.items, transform, ..Part::default() }]));
    }
    out.write(pdf, scene)?;
    Ok(result)
}

/// How text looks that is being typed, compared to how it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Format {
    /// Applied to the finished lines, in page space.
    pub transform: Affine,
    /// Factor for the gaps between the lines.
    pub spacing: f64,
    /// Left and right side of the text box, if that was changed. Like the
    /// carets, from the start of the first line as it was.
    pub sides: Option<(f64, f64)>,
    /// Nobody chose these sides. They only keep larger letters on the page.
    pub has_guessed_sides: bool,
    pub color: Choice<Rgb>,
    /// Families of fonts on this computer.
    pub font: Choice<String>,
}

impl Default for Format {
    fn default() -> Self {
        Format {
            transform: Affine::IDENTITY,
            spacing: 1.0,
            sides: None,
            has_guessed_sides: false,
            color: Choice::default(),
            font: Choice::default(),
        }
    }
}

/// Something chosen for a text or for parts of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice<T> {
    all: Option<T>,
    /// Characters of the text with a choice of their own. Later ones win.
    marked: Vec<(Range<usize>, T)>,
}

impl<T> Default for Choice<T> {
    fn default() -> Self {
        Choice { all: None, marked: vec![] }
    }
}

impl<T> Choice<T> {
    pub fn at(&self, i: usize) -> Option<&T> {
        self.marked.iter().rev().find(|(r, _)| r.contains(&i)).map(|(_, v)| v).or(self.all.as_ref())
    }

    /// Choose for a part of the text, or for everything.
    pub fn set(&mut self, part: Option<Range<usize>>, value: T) {
        match part {
            Some(part) => {
                self.marked.retain(|(r, _)| r.start < part.start || r.end > part.end);
                self.marked.push((part, value));
            }
            None => *self = Choice { all: Some(value), marked: vec![] },
        }
    }

    /// Keep the choices at their letters when `gone` is replaced by a number of
    /// new characters. These look like the first one they replace, or else like
    /// the one before.
    pub fn follow(&mut self, gone: &Range<usize>, added: usize) {
        let like = if gone.is_empty() { gone.start.checked_sub(1) } else { Some(gone.start) };
        for (r, _) in &mut self.marked {
            let grows = like.is_some_and(|i| r.contains(&i));
            let start = match r.start {
                s if s < gone.start || s == gone.start && grows => s,
                s => s.max(gone.end) - gone.len() + added,
            };
            let end = match r.end {
                e if e > gone.end => e - gone.len() + added,
                e => e.min(gone.start) + if grows { added } else { 0 },
            };
            *r = start..end.max(start);
        }
        self.marked.retain(|(r, _)| !r.is_empty());
    }
}

/// Replace the lines of a flow. What gets too long for the column continues on
/// the next line, and every word keeps its font and color on the way. With a
/// `room`, everything below makes way for new lines.
pub fn retype(
    pdf: &mut Pdf,
    scene: &Scene,
    flow: &Flow,
    segments: &[Segment],
    format: &Format,
    room: Option<&Room>,
) -> Result<Typed> {
    let before = flow.segments(scene);
    let mut notes = Notes::default();
    // Between words that were on different lines, there is no space to measure.
    let space = format.font.all.as_ref().and_then(|f| space_of(pdf, scene, flow, f));
    let respaced = space.map(|width| flow.with_space(width));
    let flow = respaced.as_ref().unwrap_or(flow);
    let resized = format.sides.map(|sides| flow.with_sides(sides));
    let has_new_font = lines_with_new_font(flow, segments, &format.font);
    let changed = if resized.is_some() {
        vec![true; segments.len()]
    } else {
        lines_to_fill(flow, segments, &before, &has_new_font)
    };
    let flow = resized.as_ref().unwrap_or(flow);
    let (mut text, runs) = FlowText::read(pdf, scene, flow, segments, &before, &format.font, &mut notes)?;
    text.arrange(&changed, format.spacing);
    let plan = room.map(|r| text.make_room(r)).unwrap_or_default();
    notes.leaves_box = plan.leaves_box;
    let has_changed = resized.is_some() || (0..text.edited).any(|i| segments[i] != before[i] || has_new_font[i]);
    let out = text.page_edit(runs, &plan, format, has_changed);

    let (carets, slants) = text.carets();
    let mut result = Typed { notes, carets, slants, ..Typed::default() };
    if plan == Plan::default() {
        out.write(pdf, scene)?;
    } else {
        let next = room.and_then(|r| r.next.as_deref());
        let sheets = write_plan(pdf, scene, out, &plan, next, &text.frame, None)?;
        result.new_pages = sheets.new;
        let cut = |(page, s): (&ObjectId, &Sheet)| Cut { page: *page, height: plan.highest_baseline(s), lift: s.lift };
        result.cuts = sheets.pages.iter().zip(&plan.sheets).map(cut).collect();
    }
    Ok(result)
}

/// Width of a space in a family of fonts, as a part of the font size.
fn space_of(pdf: &mut Pdf, scene: &Scene, flow: &Flow, family: &str) -> Option<f64> {
    let style = scene.fonts[look_of(scene, flow.lines[0]).font].style;
    let face = pdf.fonts.find_in(family, style, " ")?;
    pdf.fonts.use_char(face, ' ').map(|(_, width)| width / 1000.0)
}

/// Where the text of every line starts, in characters.
fn starts_of(segments: &[Segment]) -> Vec<usize> {
    let mut next = 0;
    let start_of = |s: &Segment| {
        let start = next;
        next += s.chars();
        start
    };
    segments.iter().map(start_of).collect()
}

fn lines_with_new_font(flow: &Flow, segments: &[Segment], font: &Choice<String>) -> Vec<bool> {
    let has_new = |(nth, (s, start)): (usize, (&Segment, usize))| {
        flow.is_edited(nth) && (start..start + s.text.chars().count()).any(|i| font.at(i).is_some())
    };
    segments.iter().zip(starts_of(segments)).enumerate().map(has_new).collect()
}

/// Which lines have to be broken again because of a change.
fn lines_to_fill(flow: &Flow, segments: &[Segment], before: &[Segment], has_new_font: &[bool]) -> Vec<bool> {
    let first_word = |s: &Segment| s.text.split_whitespace().next().map(str::to_string);
    let count = segments.len();
    (0..count)
        .map(|i| {
            // A shorter word at the start of a line may now fit into the one above.
            let below = i + 1 < count
                && flow.whole
                && (has_new_font[i + 1] || first_word(&segments[i + 1]) != first_word(&before[i + 1]));
            segments[i] != before[i] || has_new_font[i] || below
        })
        .collect()
}

/// The text of a flow while its words are put into lines again. Positions are
/// in the coordinates of the first line.
struct FlowText<'a> {
    scene: &'a Scene,
    flow: &'a Flow,
    segments: &'a [Segment],
    /// So many lines are edited. The others are only pushed down.
    edited: usize,
    frame: Affine,
    inverse: Affine,
    lines: Vec<LineText>,
    words: Vec<Vec<Word>>,
    /// Of the hyphen at the end of every line, or whatever else is there.
    hyphens: Vec<f64>,
    /// For every line break typed earlier, the word behind it. Empty lines have
    /// an empty word.
    behind_breaks: Vec<WordAt>,
    moves: Vec<Vec<Shift>>,
    /// Words that lose their hyphen.
    hidden: Vec<WordAt>,
}

struct LineText {
    /// In front of every character and behind the last one.
    carets: Vec<f64>,
    /// How far the cursor leans to the right there.
    slants: Vec<f64>,
    /// Which word each of these belongs to.
    words_at: Vec<Option<usize>>,
    /// Line breaks typed earlier that are in front of it.
    breaks_before: usize,
    /// One of them is directly in front.
    follows_break: bool,
    /// The first word that is not only there for an empty line.
    first_word: usize,
}

impl<'a> FlowText<'a> {
    /// Also returns what becomes of the runs of every line.
    fn read(
        pdf: &mut Pdf,
        scene: &'a Scene,
        flow: &'a Flow,
        segments: &'a [Segment],
        before: &[Segment],
        font: &Choice<String>,
        notes: &mut Notes,
    ) -> Result<(Self, Vec<Vec<Planned>>)> {
        let has_new_font = lines_with_new_font(flow, segments, font);
        let frame = scene.lines[flow.lines[0]].frame;
        let mut all = FlowText {
            scene,
            flow,
            segments,
            edited: if flow.whole { segments.len() } else { 1 },
            frame,
            inverse: frame.invert().context("This text cannot be edited")?,
            lines: vec![],
            words: vec![],
            hyphens: vec![],
            behind_breaks: vec![],
            moves: vec![],
            hidden: vec![],
        };
        let mut planned = vec![];
        // Typed breaks since the last word.
        let mut pending: Vec<Joint> = vec![];
        for (i, (segment, start)) in segments.iter().zip(starts_of(segments)).enumerate() {
            let line = &scene.lines[flow.lines[i]];
            // Invisible spaces at the end stay in the file as long as the line
            // still ends there. Behind a typed space or line break they would show.
            let is_end = (segment.space, segment.breaks) == (before[i].space, before[i].breaks) && !segment.text.is_empty();
            let keeps_end = is_end && !segment.text.ends_with(char::is_whitespace);
            let edited = if keeps_end { visible_units(line) } else { 0..line.units.len() };
            let bullet = flow.bullet_of(i).and_then(|(line, word)| Bullet::new(scene, line, word));
            let font_at = |c: usize| font.at(start + c).filter(|_| has_new_font[i]).map(String::as_str);
            let hunks = diff(line, &edited, &segment.text, flow.columns_of(i));
            let columns = kept_columns(line, &edited, &hunks, flow.columns_of(i));
            let (runs, line) = plan(pdf, scene, flow.lines[i], &edited, hunks, &font_at, bullet.as_ref())?;
            let x: Vec<f64> = line.carets.iter().map(|x| x + all.origin(i).0).collect();
            let begins = !pending.is_empty() && !flow.starts_block(i);
            let (typed, mut at) = words_between(segment, &x, flow.space(), begins, &|w| flow.is_bullet(i, w));
            let is_same = i > 0 && *segment == before[i] && !has_new_font[i];
            let own = if is_same { flow.words(scene, i) } else { typed };
            let goes_on = |nth: usize| flow.lines.get(nth).is_some_and(|l| scene.continues_word(*l));
            let last = own.len().saturating_sub(1);
            let is_long = |w: usize, word: &Word, has_letters: bool| {
                w == 0 && goes_on(i) || w == last && goes_on(i + 1) || flow.is_long(i, word, has_letters)
            };
            let mut own = divided(&own, &mut at, &segment.text, &x, &is_long);
            let (breaks_before, follows_break) = (all.behind_breaks.len() + pending.len(), !pending.is_empty());
            let mut first_word = 0;
            if !pending.is_empty() && !own.is_empty() {
                let mut joints = pending.clone();
                if own[0].joint.is_break() {
                    let is_new = own[0].joint != Joint::Item || !flow.starts_block(i);
                    joints.push(if is_new { own[0].joint } else { Joint::Break });
                }
                let empty = joints.len() - 1;
                first_word = empty;
                own.splice(0..0, vec![Word { x1: own[0].x0, ..own[0] }; empty]);
                own.iter_mut().zip(joints).for_each(|(w, joint)| w.joint = joint);
                at.iter_mut().flatten().for_each(|w| *w += empty);
                all.behind_breaks.extend((0..pending.len()).map(|w| (i, w)));
            } else if let Some(w) = own.first_mut().filter(|w| !w.joint.is_break()) {
                // Right behind a new bullet, the place of the text is already known.
                let above: Option<&Word> = all.words.last().and_then(|w| w.last());
                let is_placed = above.is_some_and(|w| w.joint == Joint::Space && w.x1 <= w.x0);
                w.joint = if is_placed { Joint::Glued } else { flow.joint(segments, i, &all.hyphens) };
            }
            // What is typed in front of the gap does not move the text behind it.
            let text: Vec<char> = segment.text.chars().collect();
            for (gap, was) in columns {
                let behind = (gap..text.len()).find(|c| !text[*c].is_whitespace()).and_then(|c| at[c]);
                let word = behind.filter(|w| at[gap] != Some(*w)).and_then(|w| own.get_mut(w));
                if let Some(w) = word.filter(|w| !w.joint.is_break()) {
                    w.joint = Joint::Column(w.x0 - (x[gap + 1] - all.origin(i).0 - was));
                }
            }
            if !own.is_empty() {
                pending.clear();
            }
            pending.extend(std::iter::repeat_n(Joint::Break, segment.breaks));
            if let Some(joint) = pending.last_mut().filter(|_| segment.outer) {
                *joint = Joint::Outer;
            }
            all.hyphens.push(if x.len() > 1 { x[x.len() - 1] - x[x.len() - 2] } else { 0.0 });
            notes.substitute = line.notes.substitute.or(notes.substitute.take());
            notes.lacking = line.notes.lacking.or(notes.lacking.take());
            notes.missing.extend(line.notes.missing);
            planned.push(runs);
            all.words.push(own);
            let (carets, slants) = (x, line.slants);
            all.lines.push(LineText { carets, slants, words_at: at, breaks_before, follows_break, first_word });
        }
        if let (Some(last), Some(line)) = (all.words.last_mut(), all.lines.last()) {
            let x = line.carets[0];
            all.behind_breaks.extend((0..pending.len()).map(|w| (segments.len() - 1, last.len() + w)));
            last.extend(pending.into_iter().map(|joint| Word { x0: x, x1: x, joint }));
        }
        Ok((all, planned))
    }

    /// Where a line of the PDF starts.
    fn origin(&self, nth: usize) -> Point {
        let place = |nth: usize| {
            let frame = &self.scene.lines[self.flow.lines[nth]].frame;
            self.inverse.apply((frame.e, frame.f))
        };
        // A bullet may be a little higher or lower than its text.
        if self.flow.is_mark(nth) { (place(nth).0, place(nth + 1).1) } else { place(nth) }
    }

    /// Break the lines, and make the gaps between them larger by a factor.
    fn arrange(&mut self, changed: &[bool], spacing: f64) {
        (self.moves, self.hidden) = self.flow.arrange(&self.words, changed);
        let mut lowest = 0.0;
        for nth in 0..self.moves.len() {
            let y = self.origin(nth).1;
            for m in &mut self.moves[nth] {
                if nth < self.edited {
                    lowest = (y + m.1).min(lowest);
                    m.1 += (y + m.1) * (spacing - 1.0);
                } else {
                    m.1 += lowest * (spacing - 1.0);
                }
            }
        }
    }

    /// What has to move so that the arranged text has space.
    fn make_room(&self, room: &Room) -> Plan {
        let mut baselines = vec![];
        let (mut left, mut right) = (f64::MAX, f64::MIN);
        for (nth, (words, moves)) in self.words.iter().zip(&self.moves).enumerate() {
            for (w, (dx, dy)) in words.iter().zip(moves) {
                baselines.push(self.origin(nth).1 + dy);
                (left, right) = (left.min(w.x0 + dx), right.max(w.x1 + dx));
            }
        }
        room.plan(&baselines, (left, right))
    }

    /// Whether the next line goes on right behind the last word of a line.
    fn is_continued(&self, nth: usize) -> bool {
        if self.flow.is_mark(nth) {
            return false;
        }
        let height = |nth: usize, m: Option<&Shift>| m.map(|m| self.origin(nth).1 + m.1);
        let below = self.moves.get(nth + 1).and_then(|m| height(nth + 1, m.first()));
        height(nth, self.moves[nth].last()).zip(below).is_some_and(|(a, b)| (a - b).abs() < 1e-3)
    }

    /// The part of a line that is still written, along the baseline.
    fn written_part(&self, nth: usize) -> Range<f64> {
        // From here on, the last word of the line has no hyphen any more.
        let hidden = self.hidden.iter().find(|(s, _)| *s == nth);
        let end = hidden.map_or(f64::MAX, |(s, w)| self.words[*s][*w].x1 - self.hyphens[nth]);
        // Of several invisible spaces at the end, one is enough between words.
        let last = self.lines[nth].carets.last().filter(|_| self.is_continued(nth));
        let end = last.map_or(end, |x| end.min(x + 0.5 * self.flow.space()));
        // Nor are spaces needed in front of text that now goes on behind the line
        // above.
        let goes_on = nth > 0 && !self.flow.is_mark(nth) && self.is_continued(nth - 1);
        let first = self.words[nth].get(self.lines[nth].first_word).filter(|_| goes_on);
        first.map_or(f64::MIN, |w| w.x0)..end
    }

    /// `has_changed` says that the text is another one, not just its look.
    fn page_edit(&self, runs: Vec<Vec<Planned>>, plan: &Plan, format: &Format, has_changed: bool) -> PageEdit {
        let scene = self.scene;
        let marks = breaks_in_front(&self.words, scene.breaks(self.flow.lines[0]));
        let continued = self.continued();
        // The box keeps its number when its width changes again.
        let new_id = || scene.runs.iter().filter_map(|r| r.text_box).map(|b| b.id).max().unwrap_or(0) + 1;
        let id = scene.text_box(self.flow.lines[0]).map_or_else(new_id, |b| b.id);
        let width = scene.box_width(self.flow.lines[0]);
        // A guess says nothing about the text as long as no line is full.
        let sides = format.sides.filter(|_| !format.has_guessed_sides || self.is_wrapped());
        let width = sides.map(|(left, right)| right - left).or(width);
        let mut out = PageEdit::default();
        // Place of the first character of a line in the text.
        let mut first = 0;
        for (nth, runs) in runs.into_iter().enumerate() {
            let line = &scene.lines[self.flow.lines[nth]];
            let is_edited = nth < self.edited;
            let index_at = |x: f64| self.lines[nth].carets.partition_point(|c| *c < x + 0.01).saturating_sub(1);
            let color_at = |x: f64| format.color.at(first + index_at(x)).copied().filter(|_| is_edited);
            let text: Vec<char> = self.segments[nth].text.chars().collect();
            let is_letter = |x: f64| text.get(index_at(x)).is_some_and(|c| !c.is_whitespace());
            let written = self.written_part(nth);
            let (words, moves, first_word) = (&self.words[nth], &self.moves[nth], self.lines[nth].first_word);
            let (left, y) = self.origin(nth);
            let mut word_before = None;
            for (ri, planned) in runs.into_iter().enumerate() {
                let run = &scene.runs[planned.run];
                let scale = run.scale();
                let start = left + line.run_x[ri] + planned.moved;
                // Also for lines that are new in a box.
                let text_box = width.filter(|_| is_edited);
                let text_box = text_box.map(|w| TextBox { id, width: w / run.em_along_line().max(1e-6) });
                let mut parts: Vec<Part> = vec![];
                let (mut x, mut last, mut shorter) = (0.0, None, false);
                for p in planned.items {
                    let at = start + x * scale;
                    let width = p.advance(run, &scene.fonts);
                    if at > written.end - 1e-3 || at + width * scale < written.start + 1e-3 {
                        shorter = true;
                        x += width;
                        continue;
                    }
                    let word = word_of(words, at).max(first_word);
                    let step = moves.get(word).copied().unwrap_or_default();
                    let p = match (p, self.gap_behind(nth, word, at).filter(|_| width.abs() > 1e-9)) {
                        (Piece::Original(Item::Adjust(a)), Some(gap)) => Piece::Original(Item::Adjust(a * gap / (width * scale))),
                        (p, _) => p,
                    };
                    let own = if let Piece::Foreign { color, .. } = p { color } else { None };
                    let color = color_at(at).or(own);
                    let is_new = matches!(p, Piece::Foreign { .. } | Piece::Original(Item::Glyph(_)))
                        && is_letter(at)
                        && word_before.replace(word) != Some(word);
                    let breaks = marks[nth].get(word).copied().filter(|_| is_new).unwrap_or(0);
                    let continues_word = is_new && continued[nth].get(word) == Some(&true);
                    if last.replace((step, color)) == Some((step, color)) && breaks == 0 && !continues_word {
                        parts.last_mut().unwrap().items.push(p);
                    } else {
                        let (sheet, lift) = plan.sheet_of(y + step.1);
                        let by = |along, up| {
                            let (dx, dy) = self.frame.apply_vec((along, up));
                            Affine::translate(dx, dy)
                        };
                        let (along, up) = (planned.moved + step.0, step.1 + lift);
                        let moved = sheet > 0 || along.abs() > 1e-6 || up.abs() > 1e-6;
                        let transform = if is_edited && format.transform != Affine::IDENTITY {
                            Some(by(along, step.1).then(&format.transform).then(&by(0.0, lift)))
                        } else {
                            moved.then(|| by(along, up))
                        };
                        let (breaks, continues_word) = (Some(breaks), Some(continues_word));
                        parts.push(Part { items: vec![p], x, transform, color, sheet, breaks, continues_word, text_box });
                    }
                    x += width;
                }
                // A run that lost all its text still has to be written.
                let changes = |p: &Part| p.transform.is_some() || p.color.is_some();
                // Once something changes, nobody could tell any more where a line
                // ended early.
                let breaks = parts.iter().filter_map(|p| p.breaks).max().unwrap_or(run.breaks);
                let continues_word = parts.iter().any(|p| p.continues_word == Some(true));
                let has_new_marks = (breaks, continues_word) != (run.breaks, run.continues_word);
                let is_marked = is_edited && has_changed && has_new_marks;
                if planned.touched || shorter || is_marked || is_edited && format.sides.is_some() || parts.iter().any(changes) {
                    out.runs.push((planned.run, parts));
                }
            }
            first += self.segments[nth].chars();
        }
        out
    }

    /// How far it is from a place behind a word to the next column, if that is still on the
    /// same line. The gap has to end there, or they would be two texts from now on.
    fn gap_behind(&self, nth: usize, word: usize, x: f64) -> Option<f64> {
        let (own, next) = (self.words[nth].get(word)?, self.words[nth].get(word + 1)?);
        let ((dx, dy), (next_dx, next_dy)) = (self.moves[nth][word], self.moves[nth][word + 1]);
        let is_gap = matches!(next.joint, Joint::Column(_)) && x > own.x1 - 0.01 && (dy - next_dy).abs() < 1e-3;
        is_gap.then_some(next.x0 + next_dx - x - dx)
    }

    /// Which words are the rest of one that was too long for the line above.
    fn continued(&self) -> Vec<Vec<bool>> {
        let mut above: Option<f64> = None;
        let mut is_rest = |nth: usize, w: usize| {
            let y = self.origin(nth).1 + self.moves[nth][w].1;
            match above.replace(y) {
                Some(above) => self.words[nth][w].joint == Joint::Glued && (above - y).abs() > 1e-3,
                None => self.scene.continues_word(self.flow.lines[0]),
            }
        };
        let mut out = vec![];
        for (nth, words) in self.words.iter().enumerate() {
            out.push((0..words.len()).map(|w| is_rest(nth, w)).collect());
        }
        out
    }

    /// Whether edited lines were broken only because they were full.
    fn is_wrapped(&self) -> bool {
        let text = if self.flow.whole { joined(self.segments) } else { self.segments[0].text.clone() };
        is_wrapped(&text, &self.carets().0, self.scene.lines[self.flow.lines[0]].size)
    }

    /// Where the cursor goes, and how far above the first baseline that is. Also how far
    /// it leans to the right there.
    fn carets(&self) -> (Vec<Point>, Vec<f64>) {
        let (mut out, mut slants) = (vec![], vec![]);
        // Where the text of the lines so far ends.
        let mut end: Option<Point> = None;
        let start_of = |(s, w): WordAt| (self.words[s][w].x0 + self.moves[s][w].0, self.origin(s).1 + self.moves[s][w].1);
        for (nth, segment) in self.segments.iter().enumerate().take(self.edited) {
            let (line, moves, y) = (&self.lines[nth], &self.moves[nth], self.origin(nth).1);
            let breaks = line.breaks_before;
            let start = self.behind_breaks.get(breaks.wrapping_sub(1)).filter(|_| line.follows_break).copied();
            let begins_with_gap =
                self.words[nth].first().is_some_and(|w| w.joint.is_break() || matches!(w.joint, Joint::Column(_)));
            let place = |(x, word): (&f64, &Option<usize>)| {
                if let (None, Some(start)) = (word, start) {
                    return (start_of(start).0 + x - line.carets[0], start_of(start).1);
                }
                // Spaces in front of the first word go with it.
                let word = word.or((!begins_with_gap).then_some(0));
                match (word.and_then(|w| moves.get(w)), end) {
                    (Some((dx, dy)), _) => (x + dx, y + dy),
                    (None, Some((end, y))) => (end + x - line.carets[0], y),
                    (None, None) => (*x, y),
                }
            };
            let mut places: Vec<Point> = line.carets.iter().zip(&line.words_at).map(place).collect();
            end = places.last().map(|(x, y)| (x + if segment.space { self.flow.space() } else { 0.0 }, *y));
            // The end of a line is the start of the next one, unless a space that
            // is not in the PDF is between them.
            if nth + 1 < self.edited && !segment.space && segment.breaks == 0 {
                places.pop();
            }
            // The empty lines below.
            if nth + 1 < self.edited {
                places.extend((1..segment.breaks).filter_map(|k| self.behind_breaks.get(breaks + k - 1)).map(|w| start_of(*w)));
            }
            let last = line.slants.last().copied().unwrap_or(0.0);
            slants.extend((0..places.len()).map(|i| line.slants.get(i).copied().unwrap_or(last)));
            out.extend(places);
        }
        (out, slants)
    }
}

/// For every word the number of typed line breaks in front of it. What is above
/// the first word is not known here, except that there were `first` breaks.
fn breaks_in_front(words: &[Vec<Word>], first: usize) -> Vec<Vec<usize>> {
    let (mut empty, mut is_first) = (0, true);
    let mut count = |w: &Word| {
        let is_break = w.joint.is_break() as usize;
        if w.x1 <= w.x0 && is_break > 0 {
            empty += 1;
            return 0;
        }
        let breaks = std::mem::take(&mut empty) + is_break;
        match std::mem::take(&mut is_first) {
            true if first == 0 => 0,
            true => first + breaks,
            false => breaks,
        }
    };
    words.iter().map(|line| line.iter().map(&mut count).collect()).collect()
}

/// The words of a text whose cursor positions are known, and which of them each
/// of these positions belongs to: the one it is in, in front of or behind.
/// `begins` says that a line break is in front of it, and `is_bullet` which words
/// make a new item behind one.
fn words_between(
    segment: &Segment,
    carets: &[f64],
    space: f64,
    begins: bool,
    is_bullet: &dyn Fn(&str) -> bool,
) -> (Vec<Word>, Vec<Option<usize>>) {
    let text = &segment.text;
    // The bullet of a new item, if one follows: its end in characters.
    let bullet = |rest: &str| {
        let is_before_space = |w: &&str| w.len() < rest.len() || segment.space;
        let word = rest.split(char::is_whitespace).next().filter(is_before_space).filter(|w| is_bullet(w))?;
        Some(word.chars().count())
    };
    let mut bullet_end = if begins { bullet(text) } else { None };
    let begins_item = bullet_end.is_some();

    let mut out: Vec<Word> = vec![];
    let mut at = vec![];
    let mut in_word = false;
    // Only spaces so far behind a typed line break: they indent the new line.
    let mut is_indent = false;
    for (i, (byte, c)) in text.char_indices().enumerate() {
        let (x0, x1) = (carets[i], carets[i + 1]);
        if is_break(c) {
            at.push(out.len().checked_sub(1));
            bullet_end = bullet(&text[byte + c.len_utf8()..]).map(|len| i + 1 + len);
            let joint = if c == OUTER { Joint::Outer } else { Joint::Break };
            out.push(Word { x0: x1, x1, joint: if bullet_end.is_some() { Joint::Item } else { joint } });
            (in_word, is_indent) = (true, true);
            continue;
        }
        // Behind a bullet, the text has a place of its own.
        if bullet_end == Some(i) {
            at.push(out.len().checked_sub(1));
            out.push(Word { x0: x1, x1, joint: Joint::Space });
            (in_word, is_indent) = (true, true);
            continue;
        }
        if c.is_whitespace() {
            in_word = is_indent;
        } else {
            if !in_word {
                out.push(Word { x0, x1, joint: Joint::Space });
            }
            (in_word, is_indent) = (true, false);
        }
        at.push(out.len().checked_sub(1));
        if let Some(w) = out.last_mut().filter(|_| !c.is_whitespace()) {
            w.x1 = x1;
        }
    }
    at.push(out.len().checked_sub(1));
    // The text of the item is in the next line. The space stays at the bullet.
    if bullet_end.is_some_and(|end| end + 1 == carets.len()) {
        let x = carets[carets.len() - 1] + space;
        out.push(Word { x0: x, x1: x, joint: Joint::Space });
    }
    if let Some(w) = out.first_mut().filter(|_| begins_item) {
        w.joint = Joint::Item;
    }
    (out, at)
}

/// The same words, but the long ones are divided into their letters, so that a line can
/// end behind each of them. `at` is what [`words_between`] returns, and `is_long` also
/// gets the number of the word and whether it has any letters.
fn divided(
    words: &[Word],
    at: &mut [Option<usize>],
    text: &str,
    carets: &[f64],
    is_long: &dyn Fn(usize, &Word, bool) -> bool,
) -> Vec<Word> {
    let text: Vec<char> = text.chars().collect();
    let is_letter = |i: usize| text.get(i).is_some_and(|c| !c.is_whitespace());
    let mut out: Vec<Word> = vec![];
    let mut next = 0;
    for (nth, word) in words.iter().enumerate() {
        out.push(*word);
        let start = next + at[next..].iter().take_while(|w| **w < Some(nth)).count();
        next = start + at[start..].iter().take_while(|w| **w == Some(nth)).count();
        let has_letters = (start..next).any(|i| text.get(i).is_some_and(|c| c.is_alphabetic()));
        let first = (start..next).find(|i| is_letter(*i)).filter(|_| is_long(nth, word, has_letters));
        for (i, w) in at.iter_mut().enumerate().take(next).skip(start) {
            // Accents have no width of their own and stay with their letter.
            if first.is_some_and(|first| i > first) && is_letter(i) && carets[i + 1] > carets[i] + 1e-3 {
                if let Some(before) = out.last_mut() {
                    before.x1 = carets[i];
                }
                out.push(Word { x0: carets[i], x1: word.x1, joint: Joint::Glued });
            }
            *w = Some(out.len() - 1);
        }
    }
    out
}

/// A run of an edited line and what becomes of it.
struct Planned {
    run: usize,
    items: Vec<Piece>,
    /// How far it moves along the baseline, in points.
    moved: f64,
    touched: bool,
}

/// What becomes of a line in which these `hunks` of a range are replaced.
/// `font_at` tells for every character of the new text which family of fonts was
/// chosen for it, if any.
fn plan<'a>(
    pdf: &mut Pdf,
    scene: &Scene,
    line_index: usize,
    range: &Range<usize>,
    mut hunks: Vec<Hunk>,
    font_at: &dyn Fn(usize) -> Option<&'a str>,
    bullet: Option<&Bullet>,
) -> Result<(Vec<Planned>, Retyped)> {
    struct Change {
        units: Range<usize>,
        place: InsertionPoint,
        pieces: Vec<Piece>,
    }
    let line = &scene.lines[line_index];
    let scale = |ri: usize| scene.runs[line.runs[ri]].scale();
    let slant = |ri: usize| scene.runs[line.runs[ri]].slant(&scene.fonts);
    let slant_of = |u: &Unit| match u.place {
        Place::InRun { run, .. } | Place::Before { run } => slant(run),
    };
    // Every character of the new text, and how far it leans to the right.
    let mut letters: Vec<(char, f64)> = vec![];
    let mut result = Retyped::default();
    let mut changes = vec![];
    let mut delta = 0.0;
    let mut at = range.start;
    for hunk in &mut hunks {
        let place = insertion_point(scene, line, &hunk.units);
        let font = scene.runs[line.runs[place.run]].font;
        if hunk.needs_stand_in(pdf, &scene.fonts[font], bullet) {
            // One word, one font: letters of two different fonts look broken.
            hunk.grow_to_word(line, range, |u| matches!(u, Place::InRun { run, .. }
                if scene.runs[line.runs[run]].font == font));
        }
    }
    for (first, hunk) in with_new_fonts(scene, line, range, hunks, font_at) {
        let place = insertion_point(scene, line, &hunk.units);
        let run = &scene.runs[line.runs[place.run]];
        let (mut pieces, mut advances) = (vec![], vec![]);
        for (family, text) in by_font(&hunk.text, |i| font_at(first + i)) {
            let shaped = shape(pdf, &scene.fonts, run, &text, family, bullet, &mut result.notes)?;
            pieces.extend(shaped.0);
            advances.extend(shaped.1);
        }

        for u in &line.units[at..hunk.units.start] {
            push_carets(&mut result.carets, u, delta);
            letters.extend(u.text.chars().map(|c| (c, slant_of(u))));
        }
        letters.extend(hunk.text.chars().map(|c| (c, slant(place.run))));
        at = hunk.units.end;
        let mut x = place.x + delta;
        for a in advances {
            result.carets.push(x);
            x += a * scale(place.run);
        }
        let mut removed = 0.0;
        for ri in 0..line.runs.len() {
            let run = &scene.runs[line.runs[ri]];
            if let Some(items) = items_in(line, ri, &hunk.units) {
                removed += run.items[items].iter().map(|i| run.advance(&scene.fonts, i)).sum::<f64>() * scale(ri);
            }
            removed += closed_gap(line, ri, &hunk.units);
        }
        delta = x - place.x - removed;
        changes.push(Change { units: hunk.units, place, pieces });
    }
    for u in &line.units[at..range.end] {
        push_carets(&mut result.carets, u, delta);
        letters.extend(u.text.chars().map(|c| (c, slant_of(u))));
    }
    result.slants = slants_between(&letters, slant(0));
    let end = match changes.last() {
        // Behind freshly typed text at the end of the range.
        Some(c) if c.units.end == range.end => {
            let old_end = if range.end > 0 { line.units[range.end - 1].x1 } else { line.units[0].x0 };
            old_end + delta
        }
        _ => line.units[range.end.max(1) - 1].x1 + delta,
    };
    result.carets.push(end);

    let mut out = vec![];
    // How far everything right of the changes so far moves, in points.
    let mut shift = 0.0;
    for (ri, &run_index) in line.runs.iter().enumerate() {
        let run = &scene.runs[run_index];
        let mut splices: Vec<(Range<usize>, &[Piece])> = vec![];
        for c in &changes {
            shift -= closed_gap(line, ri, &c.units);
            let removed = items_in(line, ri, &c.units);
            if ri == c.place.run {
                splices.push((removed.unwrap_or(c.place.item..c.place.item), &c.pieces));
            } else if let Some(r) = removed {
                splices.push((r, &[]));
            }
        }
        let mut items: Vec<Piece> = run.items.iter().map(|i| Piece::Original(*i)).collect();
        for (r, new) in splices.iter().rev() {
            items.splice(r.clone(), new.iter().cloned());
        }
        let touched = !splices.is_empty();
        let moved = shift;
        if touched {
            let width: f64 = items.iter().map(|p| p.advance(run, &scene.fonts)).sum();
            shift += (width - run.width) * scale(ri);
        }
        out.push(Planned { run: run_index, items, moved, touched });
    }
    Ok((out, result))
}

/// Width of the gap in front of run `ri` that disappears with these units.
/// Such gaps have no operator: runs just start further to the right.
fn closed_gap(line: &Line, ri: usize, removed: &Range<usize>) -> f64 {
    let all = &line.units;
    let Some(first) = all.iter().position(|u| matches!(u.place, Place::InRun { run, .. } if run == ri)) else {
        return 0.0;
    };
    let Some(before) = first.checked_sub(1).filter(|b| removed.contains(b)) else { return 0.0 };
    // In justified text a space can be followed by extra room; both go.
    let mut width = if first < removed.end || all[before].is_space() { all[first].x0 - all[before].x1 } else { 0.0 };
    if all[before].place == (Place::Before { run: ri }) {
        width += all[before].x1 - all[before].x0;
    }
    width
}

/// A unit can stand for several characters (a ligature); share its width.
fn push_carets(carets: &mut Vec<f64>, u: &Unit, delta: f64) {
    let n = u.text.chars().count();
    carets.extend((0..n).map(|i| u.x0 + (u.x1 - u.x0) * i as f64 / n as f64 + delta));
}

/// How far the cursor leans in front of every letter and behind the last one: like what is
/// typed there, see [`insertion_point`]. `usual` is for no letters at all.
fn slants_between(letters: &[(char, f64)], usual: f64) -> Vec<f64> {
    let slant_at = |i: usize| {
        let (before, next) = (i.checked_sub(1).map(|b| letters[b]), letters.get(i).copied());
        let starts_word = before.is_none_or(|(b, _)| b.is_whitespace() && next.is_some_and(|(c, _)| !c.is_whitespace()));
        let like = if starts_word { next } else { before };
        like.map_or(usual, |(_, slant)| slant)
    };
    (0..=letters.len()).map(slant_at).collect()
}

// ---- text: comparing -----------------------------------------------------

/// Units that are replaced by new text.
#[derive(Debug, PartialEq)]
struct Hunk {
    units: Range<usize>,
    text: String,
}

impl Hunk {
    fn needs_stand_in(&self, pdf: &mut Pdf, font: &Font, bullet: Option<&Bullet>) -> bool {
        let words = self.text.split(char::is_whitespace).filter(|w| bullet.is_none_or(|b| b.word != *w));
        let missing: String = words.flat_map(str::chars).filter(|c| font.encode(*c).is_none()).collect();
        if missing.is_empty() {
            return false;
        }
        let face = pdf.fonts.find(&font.name, font.style, &missing);
        face.and_then(|f| pdf.fonts.face(f)).is_some_and(|f| f.name != font.name)
    }

    fn grow_to_word(&mut self, line: &Line, limit: &Range<usize>, same_font: impl Fn(Place) -> bool) {
        let ok = |u: &Unit| !u.is_space() && same_font(u.place);
        if !self.text.starts_with(char::is_whitespace) {
            while self.units.start > limit.start && ok(&line.units[self.units.start - 1]) {
                self.units.start -= 1;
                self.text.insert_str(0, &line.units[self.units.start].text);
            }
        }
        if !self.text.ends_with(char::is_whitespace) {
            while self.units.end < limit.end && ok(&line.units[self.units.end]) {
                self.text.push_str(&line.units[self.units.end].text);
                self.units.end += 1;
            }
        }
    }
}

/// Find the places that differ, so that two corrections in one line do not
/// disturb what is between them. For `columns` see [`unit_text`].
fn diff(line: &Line, range: &Range<usize>, new: &str, columns: &[usize]) -> Vec<Hunk> {
    let (range, new) = narrow(line, range, new, columns);
    if range.is_empty() && new.is_empty() {
        return vec![];
    }
    let old: Vec<(char, usize)> =
        range.clone().flat_map(|u| unit_text(line, u, columns).chars().map(move |c| (c, u))).collect();
    let chars: Vec<char> = new.chars().collect();
    let (n, m) = (old.len(), chars.len());
    if n == 0 || m == 0 || n * m > 2_000_000 {
        return vec![Hunk { units: range, text: new }];
    }
    // Longest common subsequence; `best(i, j)` for the rest from there on.
    let mut table = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[at(i, j)] = if old[i].0 == chars[j] {
                table[at(i + 1, j + 1)] + 1
            } else {
                table[at(i + 1, j)].max(table[at(i, j + 1)])
            };
        }
    }
    let mut partner = vec![None; n];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old[i].0 == chars[j] {
            partner[i] = Some(j);
            (i, j) = (i + 1, j + 1);
        } else if table[at(i + 1, j)] >= table[at(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    // A unit survives only as a whole. (unit, first and last new character)
    let mut kept: Vec<(usize, usize, usize)> = vec![];
    for group in (0..n).collect::<Vec<_>>().chunk_by(|a, b| old[*a].1 == old[*b].1) {
        let Some(first) = partner[group[0]] else { continue };
        if group.iter().enumerate().all(|(k, i)| partner[*i] == Some(first + k)) {
            kept.push((old[group[0]].1, first, first + group.len()));
        }
    }
    let mut hunks: Vec<Hunk> = vec![];
    let (mut unit, mut ch) = (range.start, 0);
    kept.push((range.end, m, m));
    for (u, from, to) in kept {
        if u > unit || from > ch {
            let text: String = chars[ch..from].iter().collect();
            match hunks.last_mut() {
                // Letters that happen to match inside a changed word: retype it.
                Some(h) if line.units[h.units.end..unit].iter().all(|u| !u.is_space()) => {
                    for between in &line.units[h.units.end..unit] {
                        h.text.push_str(&between.text);
                    }
                    h.text.push_str(&text);
                    h.units.end = u;
                }
                _ => hunks.push(Hunk { units: unit..u, text }),
            }
        }
        (unit, ch) = (u + 1, to);
    }
    hunks
}

/// The gaps in front of columns that are still there: their place in the new text,
/// in characters, and where the column started.
fn kept_columns(line: &Line, range: &Range<usize>, hunks: &[Hunk], columns: &[usize]) -> Vec<(usize, f64)> {
    let count = |units: Range<usize>| line.units[units].iter().map(|u| u.text.chars().count()).sum::<usize>();
    let place = |gap: &usize| {
        let mut at = count(range.start..*gap);
        for h in hunks.iter().take_while(|h| h.units.start <= *gap) {
            if h.units.contains(gap) {
                return None;
            }
            at = at + h.text.chars().count() - count(h.units.clone());
        }
        Some((at, line.units[gap + 1].x0))
    };
    columns.iter().filter_map(place).collect()
}

/// Add the text that stays the same but gets another font. Also returns the
/// place of every hunk in the new text, in characters.
fn with_new_fonts<'a>(
    scene: &Scene,
    line: &Line,
    range: &Range<usize>,
    hunks: Vec<Hunk>,
    font_at: &dyn Fn(usize) -> Option<&'a str>,
) -> Vec<(usize, Hunk)> {
    let mut out: Vec<(usize, Hunk)> = vec![];
    let (mut unit, mut at) = (range.start, 0);
    let end = Hunk { units: range.end..range.end, text: String::new() };
    for hunk in hunks.into_iter().chain([end]) {
        // The run of the last hunk, if that can go on.
        let mut open = None;
        for u in unit..hunk.units.start {
            let Unit { place, text, .. } = &line.units[u];
            let run = match place {
                Place::InRun { run, .. } if font_at(at).is_some() => Some(*run),
                _ => None,
            };
            // Symbols would become letters.
            let is_text = |run: &usize| text != UNKNOWN && !scene.fonts[scene.runs[line.runs[*run]].font].has_symbols();
            let run = run.filter(is_text).filter(|run| !is_in_front_of_gap(line, u, *run));
            match out.last_mut().filter(|_| run.is_some() && run == open) {
                Some((_, h)) => {
                    h.units.end = u + 1;
                    h.text.push_str(text);
                }
                None if run.is_some() => out.push((at, Hunk { units: u..u + 1, text: text.clone() })),
                None => {}
            }
            open = run;
            at += text.chars().count();
        }
        unit = hunk.units.end;
        let count = hunk.text.chars().count();
        if !(hunk.units.is_empty() && count == 0) {
            out.push((at, hunk));
        }
        at += count;
    }
    out
}

/// A space at the end of a run, with the next run somewhere else. Replacing it
/// would close the gap, which can be that of a column.
fn is_in_front_of_gap(line: &Line, unit: usize, run: usize) -> bool {
    let own = &line.units[unit];
    let is_gap = |next: &Unit| !matches!(next.place, Place::InRun { run: r, .. } if r == run) && (next.x0 - own.x1).abs() > 1e-3;
    own.is_space() && line.units.get(unit + 1).is_some_and(is_gap)
}

/// Take a text apart where the chosen font changes.
fn by_font<'a>(text: &str, font_at: impl Fn(usize) -> Option<&'a str>) -> Vec<(Option<&'a str>, String)> {
    let mut out: Vec<(Option<&str>, String)> = vec![];
    for (i, c) in text.chars().enumerate() {
        let font = font_at(i);
        match out.last_mut() {
            Some((f, text)) if *f == font => text.push(c),
            _ => out.push((font, c.into())),
        }
    }
    out
}

// ---- text: planning ------------------------------------------------------

#[derive(Clone)]
enum Piece {
    Original(Item),
    /// Glyph from another font of the PDF or this computer. Its size is relative
    /// to that of the run.
    Foreign { font: ObjectId, code: Code, width: f64, size: f64, color: Option<Rgb> },
}

/// How the bullets of a list look, to write more of them.
struct Bullet<'a> {
    word: &'a str,
    run: &'a Run,
    font: &'a Font,
    object: ObjectId,
    /// Of a single symbol, which may have no known meaning.
    code: Option<Code>,
    /// Size on the page.
    size: f64,
}

impl<'a> Bullet<'a> {
    fn new(scene: &'a Scene, line: usize, word: &'a str) -> Option<Bullet<'a>> {
        let units = &scene.lines[line].units;
        let first = units.iter().position(|u| !u.is_space())?;
        let run = scene.run_of(line, &(first..first + 1));
        let font = &scene.fonts[run.font];
        let code = match units[first].place {
            Place::InRun { item, .. } if word.chars().count() == 1 => match run.items.get(item)? {
                Item::Glyph(code) => Some(*code),
                Item::Adjust(_) => None,
            },
            _ => None,
        };
        Some(Bullet { word, run, font, object: font.object?, code, size: run.visible_size() })
    }

    /// The glyphs for a bullet of this kind in front of the text of a run.
    fn pieces(&self, word: &str, host: &Run) -> Option<Vec<Piece>> {
        let same = self.code.filter(|_| word == self.word);
        let glyph = |c: char| {
            let code = same.or_else(|| self.font.encode(c))?;
            let color = self.run.color.filter(|_| self.run.color != host.color);
            Some(Piece::Foreign {
                font: self.object,
                code,
                width: self.font.width(code),
                size: self.size / host.visible_size(),
                color,
            })
        };
        word.chars().map(glyph).collect()
    }
}

impl Piece {
    fn advance(&self, run: &Run, fonts: &[Font]) -> f64 {
        match self {
            Piece::Original(i) => run.advance(fonts, i),
            Piece::Foreign { width, size, .. } => (width / 1000.0 * run.size * size + run.char_space) * run.h_scale,
        }
    }
}

/// A stretch of a run that gets its own position or color.
#[derive(Default, Clone)]
struct Part {
    items: Vec<Piece>,
    /// Offset from the start of the run, in text space.
    x: f64,
    transform: Option<Affine>,
    color: Option<Rgb>,
    /// 0 for this page, otherwise one of those that follow.
    sheet: usize,
    /// Typed line breaks in front, if that has changed.
    breaks: Option<usize>,
    /// See [`WORD_MARK`], if that has changed.
    continues_word: Option<bool>,
    /// The box it is in now, if that has changed.
    text_box: Option<TextBox>,
}

/// Something else than text that gets another place.
struct Moved {
    stream: usize,
    ops: Range<usize>,
    area: Bounds,
    transform: Affine,
    sheet: usize,
}

/// What becomes of the clips around text that is written again.
#[derive(Clone, Copy, PartialEq, Default)]
enum Clips {
    /// Text pushed out of a clip rectangle (say, a table cell) would become
    /// invisible, so moved or changed text leaves the clip.
    #[default]
    Leave,
    /// No glyph moves, so they can stay in force.
    Keep,
}

#[derive(Default)]
struct PageEdit {
    clips: Clips,
    runs: Vec<(usize, Vec<Part>)>,
    /// Text that cannot be seen, but belongs to a scan that moves.
    unseen: Vec<(Run, Vec<Part>)>,
    others: Vec<Moved>,
}

/// Items of run `ri` covered by a range of units.
fn items_in(line: &Line, ri: usize, units: &Range<usize>) -> Option<Range<usize>> {
    let mut items = line.units[units.clone()].iter().filter_map(|u| match u.place {
        Place::InRun { run, item } if run == ri => Some(item),
        _ => None,
    });
    let first = items.next()?;
    Some(first..items.next_back().unwrap_or(first) + 1)
}

/// Shrink a replacement to the part that really differs.
fn narrow(line: &Line, range: &Range<usize>, mut new: &str, columns: &[usize]) -> (Range<usize>, String) {
    let text = |unit: usize| unit_text(line, unit, columns);
    let (mut a, mut b) = (range.start, range.end);
    while a < b && !text(a).is_empty() && new.starts_with(text(a)) {
        new = &new[text(a).len()..];
        a += 1;
    }
    while b > a && !text(b - 1).is_empty() && new.ends_with(text(b - 1)) {
        new = &new[..new.len() - text(b - 1).len()];
        b -= 1;
    }
    (a..b, new.to_string())
}

/// Where new text goes.
struct InsertionPoint {
    /// The run that takes it, as an index into the runs of the line.
    run: usize,
    /// In front of this one of its items.
    item: usize,
    /// Position along the baseline.
    x: f64,
}

/// Which run takes new text, and where? New text looks like the text it
/// replaces, or like what precedes it.
fn insertion_point(scene: &Scene, line: &Line, range: &Range<usize>) -> InsertionPoint {
    let glyph = |u: &Unit| match u.place {
        Place::InRun { run, item } => Some((run, item)),
        Place::Before { .. } => None,
    };
    let units = &line.units;
    let x = units.get(range.start).map_or(units[units.len() - 1].x1, |u| u.x0);
    if let Some((run, item)) = units[range.clone()].iter().find_map(glyph) {
        return InsertionPoint { run, item, x };
    }
    // At the start of a word, stay with that word: in justified text the
    // space in front of it can be wider than its space character.
    let after_space = range.start.checked_sub(1).is_none_or(|i| units[i].is_space());
    if let Some(next) = units.get(range.end).filter(|u| after_space && !u.is_space())
        && let Some((run, item)) = glyph(next)
    {
        return InsertionPoint { run, item, x };
    }
    if let Some(i) = units[..range.start].iter().rposition(|u| glyph(u).is_some()) {
        let (run, item) = glyph(&units[i]).unwrap();
        return InsertionPoint { run, item: item + 1, x: units[range.start - 1].x1 };
    }
    let (run, item) =
        units[range.end..].iter().find_map(glyph).unwrap_or((0, scene.runs[line.runs[0]].items.len()));
    InsertionPoint { run, item, x }
}

/// Turn new text into glyphs of the chosen family of fonts, or else of the run's
/// font or a stand-in. Also returns the width of every character in text space.
fn shape(
    pdf: &mut Pdf,
    fonts: &[Font],
    run: &Run,
    text: &str,
    family: Option<&str>,
    bullet: Option<&Bullet>,
    notes: &mut Notes,
) -> Result<(Vec<Piece>, Vec<f64>)> {
    /// Gap for a space in fonts that have none, in 1/1000 em.
    const GAP: f64 = -280.0;
    let font = &fonts[run.font];
    let mut out = vec![];
    // Piece of each character; `None` if nothing can draw it.
    let mut slots: Vec<Option<usize>> = vec![];
    let mut foreign: Vec<(usize, fontdb::ID, u16, f64)> = vec![];
    let mut rest = text;
    while !rest.is_empty() {
        let blank = rest.starts_with(char::is_whitespace);
        let end = rest.find(|c: char| c.is_whitespace() != blank).unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        rest = tail;
        if blank {
            for c in word.chars() {
                if is_break(c) {
                    slots.push(None);
                    continue;
                }
                slots.push(Some(out.len()));
                let face = family.and_then(|f| pdf.fonts.find_in(f, font.style, " "));
                if let Some((face, (gid, width))) = face.and_then(|f| Some((f, pdf.fonts.use_char(f, ' ')?))) {
                    foreign.push((out.len(), face, gid, width));
                }
                out.push(Piece::Original(match font.encode(' ') {
                    Some(c) => Item::Glyph(c),
                    None => Item::Adjust(GAP / run.h_scale.max(0.1)),
                }));
            }
            continue;
        }
        // The bullet of a new item looks like the others.
        let before = text[..text.len() - rest.len() - word.len()].chars().next_back();
        // The space behind it can be the one at the end of the old line.
        let is_first = before.is_none_or(is_break) && (rest.is_empty() || rest.starts_with(char::is_whitespace));
        let bullet = bullet.filter(|b| is_first && Flow::is_like(b.word, word));
        let chosen = family.filter(|_| bullet.is_none_or(|b| !b.font.has_symbols()));
        let face = chosen.and_then(|f| pdf.fonts.find_in(f, font.style, word));
        if let Some(face) = face {
            for c in word.chars() {
                let (gid, width) = pdf.fonts.use_char(face, c).context("The font lost a letter")?;
                slots.push(Some(out.len()));
                foreign.push((out.len(), face, gid, width));
                out.push(Piece::Original(Item::Adjust(0.0)));
            }
            continue;
        }
        notes.lacking = chosen.map(str::to_string).or(notes.lacking.take());
        if let Some(pieces) = bullet.and_then(|b| b.pieces(word, run)) {
            slots.extend((0..pieces.len()).map(|i| Some(out.len() + i)));
            out.extend(pieces);
            continue;
        }
        let codes: Option<Vec<Code>> = word.chars().map(|c| font.encode(c)).collect();
        if let Some(codes) = codes {
            slots.extend((0..codes.len()).map(|i| Some(out.len() + i)));
            out.extend(codes.into_iter().map(|c| Piece::Original(Item::Glyph(c))));
            continue;
        }
        // Keep a word in one font: mixing letters of two fonts looks broken.
        let whole = pdf.fonts.find(&font.name, font.style, word);
        for c in word.chars() {
            let face = whole.or_else(|| pdf.fonts.find(&font.name, font.style, c.encode_utf8(&mut [0; 4])));
            let glyph = face.and_then(|f| Some((f, pdf.fonts.use_char(f, c)?)));
            slots.push(Some(out.len()));
            match (glyph, font.encode(c)) {
                (Some((face, (gid, width))), _) => {
                    foreign.push((out.len(), face, gid, width));
                    out.push(Piece::Original(Item::Adjust(0.0)));
                    notes.substitute = pdf.fonts.face(face).map(|f| f.name.clone());
                }
                (None, Some(code)) => out.push(Piece::Original(Item::Glyph(code))),
                (None, None) => {
                    *slots.last_mut().unwrap() = None;
                    notes.missing.push(c);
                }
            }
        }
    }
    // Embed once per face, after all its new letters are known.
    let mut objects: HashMap<fontdb::ID, ObjectId> = HashMap::new();
    for (slot, face, gid, width) in foreign {
        let font = match objects.get(&face) {
            Some(o) => *o,
            None => {
                let o = pdf.embed_font(face).context("The stand-in font could not be embedded")?;
                *objects.entry(face).or_insert(o)
            }
        };
        let code = Code { code: gid as u32, len: 2 };
        out[slot] = Piece::Foreign { font, code, width, size: 1.0, color: None };
    }
    // The same widths as those the letters are written with, or the cursor would drift away.
    let advances = slots.into_iter().map(|s| s.map_or(0.0, |s| out[s].advance(run, fonts))).collect();
    Ok((out, advances))
}

/// Apply a change of position or color to ranges of units in some lines.
fn restyle(
    pdf: &mut Pdf,
    scene: &Scene,
    ranges: &[(usize, Range<usize>)],
    clips: Clips,
    style: impl Fn(&mut Part),
) -> Result<()> {
    restyled(scene, ranges, clips, style).write(pdf, scene)
}

fn restyled(scene: &Scene, ranges: &[(usize, Range<usize>)], clips: Clips, style: impl Fn(&mut Part)) -> PageEdit {
    let mut out = PageEdit { clips, ..Default::default() };
    let runs = ranges.iter().flat_map(|(line, units)| {
        let line = &scene.lines[*line];
        line.runs.iter().enumerate().map(move |(ri, run)| (line, units, ri, *run))
    });
    for (line, units, ri, run_index) in runs {
        let run = &scene.runs[run_index];
        let Some(chosen) = items_in(line, ri, units) else { continue };
        let mut parts = vec![];
        let mut x = 0.0;
        for r in [0..chosen.start, chosen.clone(), chosen.end..run.items.len()] {
            let items: Vec<_> = run.items[r.clone()].iter().map(|i| Piece::Original(*i)).collect();
            let width: f64 = items.iter().map(|p| p.advance(run, &scene.fonts)).sum();
            if !items.is_empty() {
                let mut part = Part { items, x, ..Part::default() };
                if r == chosen {
                    style(&mut part);
                }
                parts.push(part);
            }
            x += width;
        }
        out.runs.push((run_index, parts));
    }
    out
}

// ---- text: writing -------------------------------------------------------

fn put(out: &mut Vec<u8>, nums: &[f64], op: &str) {
    for n in nums {
        out.extend_from_slice(fmt_num(*n).as_bytes());
        out.push(b' ');
    }
    out.extend_from_slice(op.as_bytes());
    out.push(b'\n');
}

fn put_matrix(out: &mut Vec<u8>, m: &Affine, op: &str) {
    put(out, &[m.a, m.b, m.c, m.d, m.e, m.f], op);
}

fn put_name(out: &mut Vec<u8>, name: &[u8]) {
    out.push(b'/');
    for b in name {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'.') {
            out.push(*b);
        } else {
            out.extend_from_slice(format!("#{b:02X}").as_bytes());
        }
    }
    out.push(b' ');
}

/// Something that edited content needs in its resources.
struct NewResource {
    category: Category,
    name: Vec<u8>,
    object: ObjectId,
}

/// The kinds of resources that edits add.
#[derive(Clone, Copy, PartialEq)]
enum Category {
    Font,
    XObject,
    /// Settings for everything that is drawn after it.
    State,
}

impl Category {
    /// Its key in the resources.
    fn key(self) -> &'static str {
        match self {
            Category::Font => "Font",
            Category::XObject => "XObject",
            Category::State => "ExtGState",
        }
    }
}

fn put_pieces(out: &mut Vec<u8>, run: &Run, pieces: &[Piece], names: &HashMap<ObjectId, Vec<u8>>) {
    let font_of = |p: &Piece| if let Piece::Foreign { font, size, .. } = p { Some((*font, *size)) } else { None };
    let mut switched = false;
    for group in pieces.chunk_by(|a, b| font_of(a) == font_of(b)) {
        let font = font_of(&group[0]);
        if let Some((f, size)) = font {
            put_name(out, &names[&f]);
            put(out, &[run.size * size], "Tf");
            switched = true;
        } else if switched {
            put_name(out, &run.font_name);
            put(out, &[run.size], "Tf");
            switched = false;
        }
        out.push(b'[');
        let mut open = false;
        for p in group {
            let hex = match p {
                Piece::Original(Item::Adjust(a)) => {
                    if std::mem::take(&mut open) {
                        out.push(b'>');
                    }
                    out.extend_from_slice(fmt_num(*a).as_bytes());
                    out.push(b' ');
                    continue;
                }
                Piece::Original(Item::Glyph(c)) | Piece::Foreign { code: c, .. } => {
                    format!("{:0w$X}", c.code, w = c.len as usize * 2)
                }
            };
            if !std::mem::replace(&mut open, true) {
                out.push(b'<');
            }
            out.extend_from_slice(hex.as_bytes());
        }
        if open {
            out.push(b'>');
        }
        out.extend_from_slice(b"] TJ\n");
    }
    if switched {
        put_name(out, &run.font_name);
        put(out, &[run.size], "Tf");
    }
}

/// An operator and what takes its place.
struct Replacement {
    op: usize,
    bytes: Vec<u8>,
}

impl Replacement {
    fn removed(op: usize) -> Self {
        Replacement { op, bytes: vec![] }
    }
}

/// What changes in one stream.
#[derive(Default)]
struct StreamEdit {
    ops: Vec<Replacement>,
    added: Vec<NewResource>,
    /// Where things were moved to, in page space.
    reach: Option<Bounds>,
}

impl StreamEdit {
    fn reaches(&mut self, quad: &Quad) {
        self.reach.get_or_insert(Bounds::EMPTY).add(quad);
    }
}

type StreamEdits = BTreeMap<usize, StreamEdit>;

impl PageEdit {
    /// Move everything in a group, or bring it to one of the next pages.
    fn of_group(scene: &Scene, group: &Group, transform: Affine, sheet: usize) -> Self {
        let moved = (transform != Affine::IDENTITY).then_some(transform);
        let clips = if moved.is_some() { Clips::Leave } else { Clips::Keep };
        let mut out = restyled(scene, &group.text, clips, |p| {
            (p.transform, p.sheet) = (moved, sheet);
        });
        out.others.extend(group.pictures.iter().map(|i| {
            let Picture { stream, op, .. } = scene.pictures[*i];
            Moved { stream, ops: op..op + 1, area: picture_area(scene, *i), transform, sheet }
        }));
        out.others.extend(group.drawings.iter().map(|i| {
            let d = &scene.drawings[*i];
            Moved { stream: d.stream, ops: d.ops.clone(), area: d.area, transform, sheet }
        }));
        out
    }

    /// Move what was recognized in some scans: the patches on their old letters, the new text
    /// and the invisible one. Otherwise the old letters would show up next to the new ones.
    fn move_recognized(&mut self, scene: &Scene, scans: &[usize], transform: Affine) {
        // The topmost picture behind something, unless that is a patch.
        let scan_behind = |at: Point, place: &[usize]| {
            let is_behind = |(i, p): &(usize, &Picture)| {
                !p.is_patch
                    && order(scene, p.stream, p.op)[..] < *place
                    && quad_contains(&scene.quad(&Selection::Picture(*i)), at, 0.5)
            };
            let behind = scene.pictures.iter().enumerate().filter(is_behind);
            behind.max_by_key(|(_, p)| order(scene, p.stream, p.op)).map(|(i, _)| i).filter(|i| scans.contains(i))
        };
        // Also what is off the page, or it would be left there when the scan comes back.
        let mut patched = BTreeSet::new();
        for p in scene.pictures.iter().chain(&scene.hidden_pictures).filter(|p| p.is_patch) {
            let quad = quad_of(&p.matrix, 0.0, 0.0, 1.0, 1.0);
            let Some(scan) = scan_behind(quad_center(&quad), &order(scene, p.stream, p.op)) else { continue };
            patched.insert(scan);
            let mut area = Bounds::EMPTY;
            area.add(&quad);
            self.others.push(Moved { stream: p.stream, ops: p.op..p.op + 1, area, transform, sheet: 0 });
        }
        let scan_of = |run: &Run| {
            run.scan_line?;
            scan_behind(run.matrix_at(run.width / 2.0).apply((0.0, 0.0)), &order(scene, run.stream, run.op))
        };
        let whole = |run: &Run| {
            let items = run.items.iter().map(|i| Piece::Original(*i)).collect();
            vec![Part { items, transform: Some(transform), ..Part::default() }]
        };
        for (i, run) in scene.runs.iter().enumerate() {
            // Without patches, the background is gone, and the text is on its own.
            if scan_of(run).is_some_and(|scan| patched.contains(&scan)) {
                self.runs.push((i, whole(run)));
            }
        }
        let unseen = scene.scanned.iter().chain(&scene.hidden).filter(|r| scan_of(r).is_some());
        self.unseen.extend(unseen.map(|r| (r.clone(), whole(r))));
    }

    /// Move a whole line as it is.
    fn move_line(&mut self, scene: &Scene, line: usize, transform: Affine, sheet: usize, breaks: Option<usize>) {
        for (i, r) in scene.lines[line].runs.iter().enumerate() {
            let items = scene.runs[*r].items.iter().map(|i| Piece::Original(*i)).collect();
            let breaks = breaks.map(|n| if i == 0 { n } else { 0 });
            let part = Part { items, transform: Some(transform), sheet, breaks, ..Part::default() };
            self.runs.push((*r, vec![part]));
        }
    }

    fn write(self, pdf: &mut Pdf, scene: &Scene) -> Result<()> {
        if self.runs.is_empty() && self.others.is_empty() {
            return Ok(());
        }
        let edits = self.streams(pdf, scene, 0)?;
        let (data, resources) = assemble(pdf, scene, edits, Content::Whole)?;
        write_page(pdf, scene, data, resources)
    }

    /// The changes of the page itself (sheet 0), or the operators that draw what
    /// goes to one of the next pages.
    fn streams(&self, pdf: &Pdf, scene: &Scene, sheet: usize) -> Result<StreamEdits> {
        enum Job<'a> {
            Text(&'a Run, &'a [Part]),
            Other(&'a Moved),
        }
        let mut jobs: BTreeMap<(usize, usize), Job> = BTreeMap::new();
        let seen = self.runs.iter().map(|(run, parts)| (&scene.runs[*run], parts));
        for (run, parts) in seen.chain(self.unseen.iter().map(|(run, parts)| (run, parts))) {
            if sheet == 0 || parts.iter().any(|p| p.sheet == sheet) {
                jobs.insert((run.stream, run.op), Job::Text(run, parts));
            }
        }
        for m in self.others.iter().filter(|m| sheet == 0 || m.sheet == sheet) {
            jobs.insert((m.stream, m.ops.start), Job::Other(m));
        }

        let mut out = StreamEdits::new();
        let mut names: HashMap<ObjectId, Vec<u8>> = HashMap::new();
        let mut walk: Option<(usize, Walk)> = None;
        for ((stream, op), job) in jobs {
            let ctx = &scene.streams[stream];
            if walk.as_ref().is_none_or(|(s, _)| *s != stream) {
                walk = Some((stream, Walk::new(ctx, &scene.page_box)));
                names.clear();
            }
            let state = walk.as_mut().unwrap().1.to(op);
            let edit = out.entry(stream).or_default();
            match job {
                Job::Text(run, parts) => {
                    let parts: Vec<&Part> = parts.iter().filter(|p| p.sheet == sheet).collect();
                    for p in parts.iter().flat_map(|p| &p.items) {
                        if let Piece::Foreign { font, .. } = p
                            && !names.contains_key(font)
                        {
                            let name = free_name(pdf, &ctx.resources, Category::Font, "EdF", *font, names.len());
                            names.insert(*font, name.clone());
                            edit.added.push(NewResource { category: Category::Font, name, object: *font });
                        }
                    }
                    for p in parts.iter().filter(|p| !self.others.is_empty() || p.sheet > 0 || p.transform.is_some()) {
                        let m = run.matrix_at(p.x).then(&p.transform.unwrap_or(Affine::IDENTITY));
                        let font = &scene.fonts[run.font];
                        let width = p.items.iter().map(|i| i.advance(run, &scene.fonts)).sum();
                        edit.reaches(&quad_of(&m, 0.0, font.descent * run.size, width, font.ascent * run.size));
                    }
                    let writer = TextWriter { ctx, state, run, parts, names: &names };
                    let bytes = if sheet == 0 { writer.replaced(self.clips)? } else { writer.copied()? };
                    // The marks are written again with the text.
                    if sheet == 0 {
                        edit.ops.extend(run.marks.iter().copied().map(Replacement::removed));
                    }
                    edit.ops.push(Replacement { op, bytes });
                }
                Job::Other(m) => {
                    let stays = m.sheet == sheet;
                    if stays {
                        edit.reaches(&m.area.corners().map(|p| m.transform.apply(p)));
                    }
                    let bytes = match sheet {
                        0 if stays => moved_ops(ctx, state, &m.ops, &m.transform)?,
                        0 => vec![],
                        _ => copied_ops(ctx, state, &m.ops, &m.transform)?,
                    };
                    edit.ops.push(Replacement { op, bytes });
                    if sheet == 0 {
                        edit.ops.extend((op + 1..m.ops.end).map(Replacement::removed));
                    }
                }
            }
        }
        Ok(out)
    }
}

/// The text of a run that is written again.
struct TextWriter<'a> {
    ctx: &'a StreamCtx,
    /// In front of the operator that shows the run.
    state: &'a State,
    run: &'a Run,
    parts: Vec<&'a Part>,
    /// Resource names of the fonts that were added.
    names: &'a HashMap<ObjectId, Vec<u8>>,
}

impl TextWriter<'_> {
    /// What takes the place of the operator.
    fn replaced(&self, clips: Clips) -> Result<Vec<u8>> {
        let TextWriter { ctx, state, run, .. } = *self;
        let mut out = vec![];
        // These operators also set the spacing for what follows.
        if ctx.ops[run.op].name == b"\"" {
            put_spacing(&mut out, run.spacing_in_file.unwrap_or(run.spacing()));
        }
        let escape = if clips == Clips::Keep { None } else { state.outermost_clip() };
        if let Some(level) = escape {
            out.extend_from_slice(b"ET\n");
            state.leave(&mut out, level);
            out.extend_from_slice(b"q\n");
            state.replay(&mut out, ctx, level.., Replay::WithoutClips);
            out.extend_from_slice(b"BT\n");
        }
        if run.spacing_in_file.is_some() {
            put_spacing(&mut out, run.spacing());
        }
        self.put_parts(&mut out)?;
        // What follows still needs it.
        if let Some(spacing) = run.spacing_in_file {
            put_spacing(&mut out, spacing);
        }
        if let Some(level) = escape {
            out.extend_from_slice(b"ET\nQ\n");
            state.reenter(&mut out, ctx, level);
            out.extend_from_slice(b"BT\n");
        }
        // Continue exactly where the original operator would have ended.
        put_matrix(&mut out, &run.line_matrix, "Tm");
        let end = run.x_before + run.width;
        let em = run.size * run.h_scale / 1000.0;
        if end.abs() > 1e-9 && em.abs() > 1e-12 {
            out.push(b'[');
            out.extend_from_slice(fmt_num(-end / em).as_bytes());
            out.extend_from_slice(b"] TJ\n");
        }
        Ok(out)
    }

    /// Text that can be drawn anywhere: brings its graphics state along.
    fn copied(&self) -> Result<Vec<u8>> {
        let mut out = b"q\n".to_vec();
        self.state.replay(&mut out, self.ctx, 0.., Replay::WithoutClips);
        out.extend_from_slice(b"BT\n");
        put_spacing(&mut out, self.run.spacing());
        self.put_parts(&mut out)?;
        out.extend_from_slice(b"ET\nQ\n");
        Ok(out)
    }

    fn put_parts(&self, out: &mut Vec<u8>) -> Result<()> {
        let run = self.run;
        for (i, part) in self.parts.iter().enumerate() {
            let inherited = if i == 0 { run.breaks } else { 0 };
            let breaks = part.breaks.unwrap_or(inherited);
            let continues_word = part.continues_word.unwrap_or(i == 0 && run.continues_word);
            let start = Affine::translate(run.x_before + part.x, 0.0).then(&run.line_matrix);
            let tm = match &part.transform {
                Some(m) => start.then(&m.in_space(&run.ctm).context("This text cannot be moved")?),
                None => start,
            };
            put_matrix(out, &tm, "Tm");
            if let Some(c) = part.color {
                put(out, &c.map(|v| v as f64), "rg");
            }
            if part.items.iter().any(|p| !matches!(p, Piece::Original(Item::Adjust(_)))) {
                let breaks = (breaks > 0).then(|| [BREAK_MARK, breaks.to_string().as_bytes()].concat());
                let text_box = part.text_box.or(run.text_box).map(|b| [BOX_MARK, b.name().as_bytes()].concat());
                let scan_line = run.scan_line.map(scan_mark);
                let word = continues_word.then(|| WORD_MARK.to_vec());
                for mark in breaks.into_iter().chain(word).chain(text_box).chain(scan_line) {
                    put_name(out, &mark);
                    out.extend_from_slice(b"MP\n");
                }
            }
            put_pieces(out, run, &part.items, self.names);
            if part.color.is_some() {
                self.state.restore_fill(out, self.ctx);
            }
        }
        Ok(())
    }
}

/// See [`SCAN_MARK`].
fn scan_mark(line: u32) -> Vec<u8> {
    [SCAN_MARK, line.to_string().as_bytes()].concat()
}

/// See [`Run::spacing`].
fn put_spacing(out: &mut Vec<u8>, (letters, words): (f64, f64)) {
    put(out, &[words], "Tw");
    put(out, &[letters], "Tc");
}

// ---- pictures and shapes -------------------------------------------------

fn bytes_of<'a>(ctx: &'a StreamCtx, ops: &Range<usize>) -> &'a [u8] {
    &ctx.data[ctx.ops[ops.start].range.start..ctx.ops[ops.end - 1].range.end]
}

const TOO_FLAT: &str = "This picture cannot be transformed";

fn moved_ops(ctx: &StreamCtx, state: &State, ops: &Range<usize>, m: &Affine) -> Result<Vec<u8>> {
    let draw = bytes_of(ctx, ops);
    let mut out = vec![];
    if let Some(level) = state.outermost_clip() {
        // The clip (a rounded corner, a crop) has to turn with the picture:
        // go back to before it was set and draw everything transformed.
        let outside = state.levels[level].start.then(&ctx.base);
        state.leave(&mut out, level);
        out.extend_from_slice(b"q\n");
        put_matrix(&mut out, &m.in_space(&outside).context(TOO_FLAT)?, "cm");
        state.replay(&mut out, ctx, level.., Replay::Everything);
        out.extend_from_slice(draw);
        out.extend_from_slice(b"\nQ\n");
        state.reenter(&mut out, ctx, level);
    } else {
        let ctm = state.ctm.then(&ctx.base);
        out.extend_from_slice(b"q\n");
        put_matrix(&mut out, &m.in_space(&ctm).context(TOO_FLAT)?, "cm");
        out.extend_from_slice(draw);
        out.extend_from_slice(b"\nQ\n");
    }
    Ok(out)
}

/// The same for another page: brings the whole graphics state along.
fn copied_ops(ctx: &StreamCtx, state: &State, ops: &Range<usize>, m: &Affine) -> Result<Vec<u8>> {
    let mut out = b"q\n".to_vec();
    put_matrix(&mut out, &m.in_space(&ctx.base).context(TOO_FLAT)?, "cm");
    state.replay(&mut out, ctx, 0.., Replay::Everything);
    out.extend_from_slice(bytes_of(ctx, ops));
    out.extend_from_slice(b"\nQ\n");
    Ok(out)
}

// ---- making room ---------------------------------------------------------

/// Pages that took what did not fit.
struct Sheets {
    pages: Vec<ObjectId>,
    /// How many of them did not exist before.
    new: usize,
}

/// What goes to another page: drawing commands, what they need, annotations.
struct Transfer {
    data: Vec<u8>,
    resources: Dictionary,
    annotations: Vec<Object>,
}

/// An annotation that goes along with what is under it.
struct MovedAnnotation {
    /// Its place in the list of the page.
    index: usize,
    transform: Affine,
    /// 0 for this page, otherwise one of those that follow.
    sheet: usize,
}

/// Write a page together with everything that makes room on it. `next` is the
/// page that already has text from this one, `on_top` what comes from the page
/// before.
fn write_plan(
    pdf: &mut Pdf,
    scene: &Scene,
    mut edit: PageEdit,
    plan: &Plan,
    next: Option<&(std::rc::Rc<Scene>, Room)>,
    frame: &Affine,
    on_top: Option<Transfer>,
) -> Result<Sheets> {
    let mut annotations = vec![];
    for step in &plan.steps {
        let (dx, dy) = frame.apply_vec((0.0, step.up));
        let (transform, sheet) = (Affine::translate(dx, dy), step.sheet);
        let mut other = |stream, ops, area| edit.others.push(Moved { stream, ops, area, transform, sheet });
        match step.element {
            Element::Line(l) => edit.move_line(scene, l, transform, sheet, None),
            Element::Picture(i) => {
                let p = &scene.pictures[i];
                let mut area = Bounds::EMPTY;
                area.add(&quad_of(&p.matrix, 0.0, 0.0, 1.0, 1.0));
                other(p.stream, p.op..p.op + 1, area);
            }
            Element::Drawing(i) => {
                let d = &scene.drawings[i];
                other(d.stream, d.ops.clone(), d.area);
            }
            Element::Form(s) => {
                if let Some(OpRef { stream, op }) = scene.streams[s].parent {
                    other(stream, op..op + 1, scene.streams[s].area);
                }
            }
            Element::Annotation(i) => annotations.push(MovedAnnotation { index: i, transform, sheet }),
        }
    }

    // Everything is read from the page as it was, so collect it before writing.
    let mut transfers = vec![];
    for sheet in 1..=plan.sheets.len() {
        let edits = edit.streams(pdf, scene, sheet)?;
        let (data, resources) = assemble(pdf, scene, edits, Content::OnlyEdits)?;
        transfers.push(Transfer { data, resources, annotations: vec![] });
    }
    let edits = edit.streams(pdf, scene, 0)?;
    let (mut data, mut resources) = assemble(pdf, scene, edits, Content::Whole)?;
    let mut arrived = vec![];
    if let Some(t) = on_top {
        data = put_first(pdf, scene, &data, &mut resources, &t.data, t.resources);
        arrived = t.annotations;
    }
    write_page(pdf, scene, data, resources)?;
    move_annotations(pdf, scene, &annotations, arrived, &mut transfers);

    let mut out = Sheets { pages: vec![], new: 0 };
    let mut before = scene.page;
    let count = transfers.len();
    for (i, (transfer, sheet)) in transfers.into_iter().zip(&plan.sheets).enumerate() {
        let page = if let Some((scene, room)) = next.filter(|_| i + 1 == count) {
            let plan = room.plan_below(sheet);
            let next = room.next.as_deref();
            out.new += write_plan(pdf, scene, PageEdit::default(), &plan, next, frame, Some(transfer))?.new;
            scene.page
        } else {
            let page = pdf.add_page(before, PageSize::Same);
            let data = redact::without_idle_fonts(transfer.data);
            let resources = redact::without_unused(pdf, &data, transfer.resources);
            let mut st = Stream::new(Dictionary::new(), data);
            let _ = st.compress();
            let content = pdf.add(st);
            let mut dict = pdf.page_dict(page).clone();
            dict.set("Contents", content);
            dict.set("Resources", resources);
            pdf.set(page, dict);
            add_annotations(pdf, page, transfer.annotations);
            out.new += 1;
            page
        };
        pdf.set_continuation(before, page, sheet.gap);
        out.pages.push(page);
        before = page;
    }
    Ok(out)
}

/// Add drawing commands that come from the page before. They are read first, so
/// that copied text has the right order.
fn put_first(
    pdf: &mut Pdf,
    scene: &Scene,
    page: &[u8],
    resources: &mut Dictionary,
    content: &[u8],
    needed: Dictionary,
) -> Vec<u8> {
    let mut data = b"q\n".to_vec();
    if let Some(all) = merged(pdf, resources, &needed) {
        *resources = all;
        data.extend_from_slice(content);
    } else {
        // The same names stand for different things, so it needs a space of its own.
        let b = &scene.page_box;
        let dict = dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "Resources" => needed,
            "BBox" => [b.x0, b.y0, b.x1, b.y1].map(Object::Real).to_vec(),
        };
        let mut st = Stream::new(dict, content.to_vec());
        let _ = st.compress();
        let id = pdf.add(st);
        let name = free_name(pdf, resources, Category::XObject, "EdX", id, 0);
        *resources = with_resources(pdf, resources, &[NewResource { category: Category::XObject, name: name.clone(), object: id }]);
        put_name(&mut data, &name);
        data.extend_from_slice(b"Do\n");
    }
    data.extend_from_slice(b"Q\n");
    data.extend_from_slice(page);
    data
}

/// Both resources in one, unless they use a name for different things.
fn merged(pdf: &Pdf, a: &Dictionary, b: &Dictionary) -> Option<Dictionary> {
    let mut out = a.clone();
    for (category, theirs) in b {
        let Some(theirs) = pdf.doc.dict(theirs) else {
            // An old list of what is used, without meaning today.
            continue;
        };
        let mut all = pdf.doc.look(a, category).and_then(|o| pdf.doc.dict(o)).cloned().unwrap_or_default();
        for (name, object) in theirs {
            if all.get(name).is_ok_and(|own| own != object) {
                return None;
            }
            all.set(name.clone(), object.clone());
        }
        out.set(category.clone(), all);
    }
    Some(out)
}

/// Links and form fields go where the text under them goes.
fn move_annotations(
    pdf: &mut Pdf,
    scene: &Scene,
    moved: &[MovedAnnotation],
    arrived: Vec<Object>,
    transfers: &mut [Transfer],
) {
    if moved.is_empty() {
        add_annotations(pdf, scene.page, arrived);
        return;
    }
    let mut kept = vec![];
    for (i, (object, dict)) in room::annotations(pdf, scene).into_iter().enumerate() {
        let step = moved.iter().find(|a| a.index == i);
        let (Some(MovedAnnotation { transform: m, sheet, .. }), Some(mut dict)) = (step, dict) else {
            kept.push(object);
            continue;
        };
        for key in [&b"Rect"[..], b"QuadPoints", b"L", b"CL", b"Vertices", b"InkList"] {
            if let Some(points) = pdf.doc.look(&dict, key).map(|o| moved_points(pdf, o, m)) {
                dict.set(key, points);
            }
        }
        let object = match object.as_reference() {
            Ok(id) => {
                pdf.set(id, dict);
                object
            }
            Err(_) => dict.into(),
        };
        match sheet.checked_sub(1) {
            Some(s) => transfers[s].annotations.push(object),
            None => kept.push(object),
        }
    }
    let mut page = pdf.page_dict(scene.page).clone();
    page.set("Annots", kept);
    pdf.set(scene.page, page);
    add_annotations(pdf, scene.page, arrived);
}

/// A list of x and y in turn, or a list of such lists.
fn moved_points(pdf: &Pdf, points: &Object, m: &Affine) -> Object {
    let Object::Array(all) = points else { return points.clone() };
    let mut out = vec![];
    for pair in all.chunks(2) {
        let n: Vec<f64> = pair.iter().filter_map(|o| num_of(Some(pdf.doc.deref(o)))).collect();
        if let [x, y] = n[..] {
            let (x, y) = m.apply((x, y));
            out.extend([Object::Real(x), Object::Real(y)]);
        } else {
            out.extend(pair.iter().map(|o| moved_points(pdf, pdf.doc.deref(o), m)));
        }
    }
    out.into()
}

fn add_annotations(pdf: &mut Pdf, page: ObjectId, added: Vec<Object>) {
    if added.is_empty() {
        return;
    }
    for id in added.iter().filter_map(|o| o.as_reference().ok()) {
        if let Some(Object::Dictionary(d)) = pdf.doc.objects.get(&id) {
            let mut d = d.clone();
            d.set("P", page);
            pdf.set(id, d);
        }
    }
    let mut dict = pdf.page_dict(page).clone();
    let mut all = pdf.doc.look(&dict, b"Annots").and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
    all.extend(added);
    dict.set("Annots", all);
    pdf.set(page, dict);
}

// ---- adding --------------------------------------------------------------

/// Text that is not on the page yet. It looks like the rest of the page.
#[derive(Clone, Debug)]
pub struct NewText {
    /// Start of the baseline as displayed: from the top left, y down.
    pub at: Point,
    pub size: f64,
    font: String,
    style: Style,
    color: Rgb,
}

/// What new text says until something is typed.
pub const PLACEHOLDER: &str = "Text";

impl NewText {
    pub fn like(scene: &Scene, at: Point) -> NewText {
        match usual_text(scene) {
            Some(look) => NewText::with_look(scene, look, at),
            None => NewText { at, size: 12.0, font: "Helvetica".into(), style: Style::default(), color: [0.0; 3] },
        }
    }

    /// Looks like most of a line. Its start can be a bullet with another font.
    pub fn like_line(scene: &Scene, line: usize, at: Point) -> NewText {
        NewText::with_look(scene, look_of(scene, line), at)
    }

    /// For the page after this one: looks like the text at the end of it, as if
    /// that went on.
    pub fn like_end(scene: &Scene, at: Point) -> NewText {
        let mut text = last_line(scene).map_or_else(|| NewText::like(scene, at), |l| NewText::like_line(scene, l, at));
        // White text needs the dark background of its own page.
        if text.color.iter().all(|c| *c > 0.9) {
            text.color = [0.0; 3];
        }
        text
    }

    fn with_look(scene: &Scene, TextLook { font, size, color }: TextLook, at: Point) -> NewText {
        let font = &scene.fonts[font];
        NewText { at, size: size.clamp(4.0, 72.0), font: font.name.clone(), style: font.style, color }
    }
}

pub fn add_text(pdf: &mut Pdf, scene: &Scene, text: &NewText) -> Result<()> {
    let face = pdf.fonts.find(&text.font, text.style, PLACEHOLDER).context("No suitable font was found on this computer")?;
    let glyphs: String =
        PLACEHOLDER.chars().filter_map(|c| pdf.fonts.use_char(face, c)).map(|(g, _)| format!("{g:04X}")).collect();
    let font = pdf.embed_font(face).context("The font could not be embedded")?;
    let name = free_name(pdf, &scene.streams[0].resources, Category::Font, "EdF", font, 0);
    let mut out = b"BT\n".to_vec();
    put_name(&mut out, &name);
    put(&mut out, &[text.size], "Tf");
    put(&mut out, &text.color.map(|c| c as f64), "rg");
    let upright = Affine::new(1.0, 0.0, 0.0, -1.0, text.at.0, text.at.1);
    put_matrix(&mut out, &upright.then(&from_view(scene)?), "Tm");
    out.extend_from_slice(format!("<{glyphs}> Tj\nET\n").as_bytes());
    append(pdf, scene, out, vec![NewResource { category: Category::Font, name, object: font }])
}

/// The font of invisible text, which only has to know all of the letters.
fn font_for_scans<'a>(pdf: &mut Pdf, lines: impl Iterator<Item = &'a ocr::Line>) -> Result<Option<(fontdb::ID, ObjectId)>> {
    let letters: BTreeSet<char> = lines.flat_map(|l| &l.words).flat_map(|w| w.text.chars()).collect();
    if letters.is_empty() {
        return Ok(None);
    }
    let face = pdf
        .fonts
        .find("Helvetica", Style::default(), PLACEHOLDER)
        .context("No suitable font was found on this computer")?;
    for letter in letters.into_iter().chain([' ']) {
        pdf.fonts.use_char(face, letter);
    }
    let font = pdf.embed_font(face).context("The font could not be embedded")?;
    Ok(Some((face, font)))
}

/// Where a line that was read starts, with y up, how long it is, and its size.
fn place_of(line: &ocr::Line) -> Option<(Affine, f64, f64)> {
    let (first, last) = (line.words.first()?, line.words.last()?);
    let (dx, dy) = (last.end.0 - first.start.0, last.end.1 - first.start.1);
    let length = dx.hypot(dy);
    if length < 0.01 {
        return None;
    }
    let (ux, uy) = (dx / length, dy / length);
    // The height contains what is below the baseline.
    let below = 0.2 * line.height;
    let frame = Affine::new(ux, uy, uy, -ux, first.start.0 + uy * below, first.start.1 - ux * below);
    Some((frame, length, 0.9 * line.height))
}

/// Text that nobody sees, on top of a picture that shows it. It can be found, and
/// copied in other programs. Its places are in points of the page as displayed.
/// `number` is that of the line, see [`SCAN_MARK`].
fn put_scanned_line(out: &mut Vec<u8>, pdf: &mut Pdf, face: fontdb::ID, line: &ocr::Line, number: u32, to_page: &Affine) {
    let Some((frame, _, size)) = place_of(line) else { return };
    put_matrix(out, &Affine::scale(size, size).then(&frame).then(to_page), "Tm");
    for (i, word) in line.words.iter().enumerate() {
        let space = if i + 1 < line.words.len() { " " } else { "" };
        let glyphs: Vec<(u16, f64)> =
            word.text.chars().chain(space.chars()).filter_map(|c| pdf.fonts.use_char(face, c)).collect();
        let natural = glyphs.iter().map(|g| g.1).sum::<f64>() / 1000.0 * size;
        let wanted = (word.end.0 - word.start.0).hypot(word.end.1 - word.start.1);
        if natural <= 0.0 || wanted <= 0.0 {
            continue;
        }
        // As wide as in the picture, whatever font that shows.
        put(out, &[100.0 * wanted / natural], "Tz");
        put_name(out, &scan_mark(number));
        out.extend_from_slice(b"MP\n");
        let codes: String = glyphs.iter().map(|g| format!("{:04X}", g.0)).collect();
        out.extend_from_slice(format!("<{codes}> Tj\n").as_bytes());
    }
}

/// Put a picture on the page. `at` is its top left corner as displayed.
pub fn add_picture(pdf: &mut Pdf, scene: &Scene, picture: NewPicture, at: Point, size: (f64, f64)) -> Result<()> {
    let id = picture.store(pdf);
    let name = free_name(pdf, &scene.streams[0].resources, Category::XObject, "EdI", id, 0);
    let place = Affine::new(size.0, 0.0, 0.0, -size.1, at.0, at.1 + size.1);
    let mut out = vec![];
    put_matrix(&mut out, &place.then(&from_view(scene)?), "cm");
    put_name(&mut out, &name);
    out.extend_from_slice(b"Do\n");
    append(pdf, scene, out, vec![NewResource { category: Category::XObject, name, object: id }])
}

/// Put handwriting on the page, all of it as one shape. A line consists of the
/// points where the pen was, as displayed.
pub fn add_handwriting(pdf: &mut Pdf, scene: &Scene, lines: &[Vec<Point>], color: Rgb, thickness: f64) -> Result<()> {
    let to_page = from_view(scene)?;
    // More digits would only make the file larger.
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    let mut out = vec![];
    put(&mut out, &color.map(f64::from), "RG");
    put(&mut out, &[thickness], "w");
    // Round ends and corners.
    put(&mut out, &[1.0], "J");
    put(&mut out, &[1.0], "j");
    for line in lines {
        let line: Vec<Point> = line.iter().map(|p| to_page.apply(*p)).map(|(x, y)| (round(x), round(y))).collect();
        put_smooth(&mut out, &line);
    }
    put(&mut out, &[], "S");
    append(pdf, scene, out, vec![])
}

/// A path without corners: it goes through the middle between two points each,
/// and is pulled towards the points themselves.
fn put_smooth(out: &mut Vec<u8>, line: &[Point]) {
    let Some((first, rest)) = line.split_first() else { return };
    put(out, &[first.0, first.1], "m");
    let Some(last) = rest.last() else {
        // A dot. Some programs do not draw a line without any length.
        put(out, &[first.0 + 0.01, first.1], "l");
        return;
    };
    let mut from = *first;
    for pair in rest.windows(2) {
        let (pull, next) = (pair[0], pair[1]);
        let to = ((pull.0 + next.0) / 2.0, (pull.1 + next.1) / 2.0);
        let toward = |p: Point| (p.0 + (pull.0 - p.0) * 2.0 / 3.0, p.1 + (pull.1 - p.1) * 2.0 / 3.0);
        let (a, b) = (toward(from), toward(to));
        put(out, &[a.0, a.1, b.0, b.1, to.0, to.1], "c");
        from = to;
    }
    put(out, &[last.0, last.1], "l");
}

fn from_view(scene: &Scene) -> Result<Affine> {
    scene.page_box.to_view().invert().context("This page cannot be edited")
}

/// Draw something on top of everything else on the page.
fn append(pdf: &mut Pdf, scene: &Scene, content: Vec<u8>, added: Vec<NewResource>) -> Result<()> {
    let ctx = &scene.streams[0];
    // Closes whatever the page left open, so this starts from a clean state.
    let mut data = splice(ctx, vec![]);
    data.extend_from_slice(b"q\n");
    data.extend_from_slice(&content);
    data.extend_from_slice(b"Q\n");
    let resources = with_resources(pdf, &ctx.resources, &added);
    write_page(pdf, scene, data, resources)
}

// ---- graphics state ------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Fill,
    Clip,
    /// A clip that covers the whole page and therefore has no effect.
    PageClip,
    Other,
}

struct Level {
    /// CTM (relative to the stream) when this `q` level was opened.
    start: Affine,
    /// What changed the state on this level.
    entries: Vec<Entry>,
}

struct Entry {
    bytes: Range<usize>,
    kind: Kind,
    /// The operator, if it only sets something, so that a later one can replace it.
    setter: Option<usize>,
}

impl Level {
    fn add(&mut self, bytes: Range<usize>, kind: Kind) {
        self.entries.push(Entry { bytes, kind, setter: None });
    }

    /// Without what this replaces: a chart can set thousands of colors on the same
    /// level, and all of them would be written again for each of its pieces.
    fn set(&mut self, ops: &[Op], at: usize, kind: Kind) {
        self.entries.retain(|e| e.setter.is_none_or(|before| !replaces(&ops[at], &ops[before])));
        self.entries.push(Entry { bytes: ops[at].range.clone(), kind, setter: Some(at) });
    }
}

/// Whether an operator sets everything again that an earlier one has set.
fn replaces(op: &Op, before: &Op) -> bool {
    let old = &before.name[..];
    match &op.name[..] {
        b"g" | b"rg" | b"k" | b"cs" => matches!(old, b"g" | b"rg" | b"k" | b"cs" | b"sc" | b"scn"),
        b"G" | b"RG" | b"K" | b"CS" => matches!(old, b"G" | b"RG" | b"K" | b"CS" | b"SC" | b"SCN"),
        // The color space stays.
        b"sc" | b"scn" => matches!(old, b"sc" | b"scn"),
        b"SC" | b"SCN" => matches!(old, b"SC" | b"SCN"),
        // What it sets is in the resources.
        b"gs" => old == b"gs" && op.args == before.args,
        name => old == name,
    }
}

/// The open `q` levels at some operator and what was set on each. Replaying it
/// reproduces the state after leaving a level.
struct State {
    levels: Vec<Level>,
    ctm: Affine,
}

/// A path in a stream.
struct Path {
    bytes: Range<usize>,
    /// It is a single rectangle around the whole page.
    covers_page: bool,
}

/// Goes through a stream and keeps track of the state.
struct Walk<'a> {
    ctx: &'a StreamCtx,
    page: &'a PageBox,
    /// The next operator.
    at: usize,
    state: State,
    /// The path being built.
    path: Option<Path>,
    /// The same once `W` was seen.
    clip: Option<Path>,
}

impl<'a> Walk<'a> {
    fn new(ctx: &'a StreamCtx, page: &'a PageBox) -> Self {
        let levels = vec![Level { start: Affine::IDENTITY, entries: vec![] }];
        Walk { ctx, page, at: 0, state: State { levels, ctm: Affine::IDENTITY }, path: None, clip: None }
    }

    /// The state in front of an operator. Only goes forward.
    fn to(&mut self, upto: usize) -> &State {
        let Walk { ctx, page, at, state: State { levels, ctm }, path, clip } = self;
        for (i, op) in ctx.ops.iter().enumerate().take(upto).skip(*at) {
            let top = levels.last_mut().unwrap();
            match &op.name[..] {
                b"q" => levels.push(Level { start: *ctm, entries: vec![] }),
                b"Q" => {
                    if levels.len() > 1 {
                        *ctm = levels.pop().unwrap().start;
                    }
                }
                b"cm" => {
                    if let Some([a, b, c, d, e, f]) = op.nums() {
                        *ctm = Affine::new(a, b, c, d, e, f).then(ctm);
                        top.add(op.range.clone(), Kind::Other);
                    }
                }
                b"g" | b"rg" | b"k" | b"cs" | b"sc" | b"scn" => {
                    top.set(&ctx.ops, i, Kind::Fill);
                }
                b"G" | b"RG" | b"K" | b"CS" | b"SC" | b"SCN" | b"gs" | b"w" | b"J" | b"j" | b"M" | b"d"
                | b"ri" | b"i" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Tf" | b"Tr" | b"Ts" => {
                    top.set(&ctx.ops, i, Kind::Other);
                }
                b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" => {
                    match path {
                        Some(path) => {
                            path.bytes.end = op.range.end;
                            path.covers_page = false;
                        }
                        None => {
                            let covers_page = op.name == b"re" && covers_page(op, &ctm.then(&ctx.base), page);
                            *path = Some(Path { bytes: op.range.clone(), covers_page });
                        }
                    }
                }
                b"W" | b"W*" => {
                    if let Some(Path { bytes, covers_page }) = path {
                        *clip = Some(Path { bytes: bytes.start..op.range.end, covers_page: *covers_page });
                    }
                }
                b"n" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                    *path = None;
                    if let Some(Path { bytes, covers_page }) = clip.take() {
                        top.add(bytes, if covers_page { Kind::PageClip } else { Kind::Clip });
                    }
                }
                _ => {}
            }
        }
        self.at = upto.max(self.at);
        &self.state
    }
}

/// Which part of the graphics state is set again.
#[derive(Clone, Copy, PartialEq)]
enum Replay {
    Everything,
    WithoutClips,
}

impl State {
    fn at(ctx: &StreamCtx, upto: usize, page: &PageBox) -> State {
        let mut walk = Walk::new(ctx, page);
        walk.to(upto);
        walk.state
    }

    fn outermost_clip(&self) -> Option<usize> {
        self.levels.iter().position(|l| l.entries.iter().any(|e| e.kind == Kind::Clip))
    }

    /// Close all levels from `level` on. Level 0 is the wrapper `q` that
    /// `write_stream` puts around the content.
    fn leave(&self, out: &mut Vec<u8>, level: usize) {
        for _ in level..self.levels.len() {
            out.extend_from_slice(b"Q\n");
        }
    }

    fn replay(&self, out: &mut Vec<u8>, ctx: &StreamCtx, levels: std::ops::RangeFrom<usize>, what: Replay) {
        for l in &self.levels[levels] {
            self.replay_level(out, ctx, l, what);
        }
    }

    fn replay_level(&self, out: &mut Vec<u8>, ctx: &StreamCtx, l: &Level, what: Replay) {
        for e in &l.entries {
            let is_clip = matches!(e.kind, Kind::Clip | Kind::PageClip);
            if is_clip && what == Replay::WithoutClips {
                continue;
            }
            out.extend_from_slice(&ctx.data[e.bytes.clone()]);
            out.extend_from_slice(if is_clip { b" n\n" } else { b"\n" });
        }
    }

    fn reenter(&self, out: &mut Vec<u8>, ctx: &StreamCtx, level: usize) {
        for l in &self.levels[level..] {
            out.extend_from_slice(b"q\n");
            self.replay_level(out, ctx, l, Replay::Everything);
        }
    }

    fn restore_fill(&self, out: &mut Vec<u8>, ctx: &StreamCtx) {
        let mut any = false;
        for e in self.levels.iter().flat_map(|l| &l.entries).filter(|e| e.kind == Kind::Fill) {
            out.extend_from_slice(&ctx.data[e.bytes.clone()]);
            out.push(b'\n');
            any = true;
        }
        if !any {
            out.extend_from_slice(b"0 g\n");
        }
    }
}

fn covers_page(re: &Op, ctm: &Affine, page: &PageBox) -> bool {
    let Some([x, y, w, h]) = re.nums() else { return false };
    if ctm.b.abs() + ctm.c.abs() > 1e-6 && ctm.a.abs() + ctm.d.abs() > 1e-6 {
        return false;
    }
    let (p, q) = (ctm.apply((x, y)), ctm.apply((x + w, y + h)));
    const SLACK: f64 = 1.5;
    p.0.min(q.0) <= page.x0 + SLACK
        && p.1.min(q.1) <= page.y0 + SLACK
        && p.0.max(q.0) >= page.x1 - SLACK
        && p.1.max(q.1) >= page.y1 - SLACK
}

// ---- writing back --------------------------------------------------------

/// Replace operators and make sure the content runs inside its own `q … Q`,
/// so that edits can leave every clip the stream sets itself.
fn splice(ctx: &StreamCtx, mut edits: Vec<Replacement>) -> Vec<u8> {
    edits.sort_by_key(|e| e.op);
    let mut depth = 0;
    let mut stray = vec![];
    for (i, op) in ctx.ops.iter().enumerate() {
        match &op.name[..] {
            b"q" => depth += 1,
            b"Q" if depth == 0 => stray.push(i),
            b"Q" => depth -= 1,
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(ctx.data.len() + 256);
    out.extend_from_slice(b"q\n");
    let mut pos = 0;
    let mut edits = edits.into_iter().peekable();
    for (i, op) in ctx.ops.iter().enumerate() {
        let replacement = match edits.next_if(|e| e.op == i) {
            Some(edit) => edit.bytes,
            // A surplus `Q` is ignored by viewers but would close our wrapper.
            None if stray.contains(&i) => vec![],
            None => continue,
        };
        out.extend_from_slice(&ctx.data[pos..op.range.start]);
        out.push(b'\n');
        out.extend_from_slice(&replacement);
        pos = op.range.end;
    }
    out.extend_from_slice(&ctx.data[pos..]);
    out.push(b'\n');
    for _ in 0..=depth {
        out.extend_from_slice(b"Q\n");
    }
    out
}

/// A resource name that is unused, or already stands for the same object.
fn free_name(
    pdf: &Pdf,
    resources: &Dictionary,
    category: Category,
    prefix: &str,
    target: ObjectId,
    skip: usize,
) -> Vec<u8> {
    let used = pdf.doc.look(resources, category.key().as_bytes()).and_then(|o| pdf.doc.dict(o));
    if let Some(d) = used
        && let Some((name, _)) = d.iter().find(|(_, o)| o.as_reference().ok() == Some(target))
    {
        return name.clone();
    }
    (0..)
        .map(|i| format!("{prefix}{i}").into_bytes())
        .filter(|n| used.is_none_or(|d| !d.has(n)))
        .nth(skip)
        .unwrap()
}

fn with_resources(pdf: &Pdf, base: &Dictionary, added: &[NewResource]) -> Dictionary {
    let mut out = base.clone();
    for NewResource { category, name, object } in added {
        let mut sub = pdf
            .doc
            .look(&out, category.key().as_bytes())
            .and_then(|o| o.as_dict().ok())
            .cloned()
            .unwrap_or_default();
        sub.set(name.clone(), *object);
        out.set(category.key(), sub);
    }
    out
}

/// Replace the content of the page itself.
fn write_page(pdf: &mut Pdf, scene: &Scene, data: Vec<u8>, resources: Dictionary) -> Result<()> {
    if !scene.complete {
        // The page is written as a whole, without the missing part.
        bail!("A part of this page is damaged and would get lost, so the page cannot be edited");
    }
    let data = redact::without_idle_fonts(data);
    let resources = redact::without_unused(pdf, &data, resources);
    let mut st = Stream::new(Dictionary::new(), data);
    let _ = st.compress();
    let content = pdf.add(st);
    let mut page = pdf.page_dict(scene.page).clone();
    page.set("Contents", content);
    page.set("Resources", resources);
    pdf.set(scene.page, page);
    pdf.touch(scene.page);
    Ok(())
}

/// Store an edited stream.
fn write_stream(
    pdf: &mut Pdf,
    scene: &Scene,
    stream: usize,
    ops: Vec<Replacement>,
    added: Vec<NewResource>,
) -> Result<()> {
    let edits = StreamEdits::from([(stream, StreamEdit { ops, added, reach: None })]);
    let (data, resources) = assemble(pdf, scene, edits, Content::Whole)?;
    write_page(pdf, scene, data, resources)
}

/// What a stream that is put together consists of.
#[derive(Clone, Copy, PartialEq)]
enum Content {
    /// Everything it had, with the edits.
    Whole,
    /// Nothing but the edits.
    OnlyEdits,
}

/// Put edited streams together, up to the content of the page. A form may be
/// shown in several places, so it is never changed in place: the edited copy is
/// linked in by its parents.
fn assemble(pdf: &mut Pdf, scene: &Scene, mut edits: StreamEdits, content: Content) -> Result<(Vec<u8>, Dictionary)> {
    // Forms come after the streams they are used in.
    while let Some((stream, edit)) = edits.pop_last() {
        let ctx = &scene.streams[stream];
        let resources = with_resources(pdf, &ctx.resources, &edit.added);
        let data = if content == Content::OnlyEdits {
            let mut ops = edit.ops;
            ops.sort_by_key(|e| e.op);
            ops.into_iter().flat_map(|e| e.bytes).collect()
        } else {
            splice(ctx, edit.ops)
        };
        debug_assert!(!parse(&data).is_empty());
        let Some(OpRef { stream: parent, op }) = ctx.parent else { return Ok((data, resources)) };
        let Some(Object::Stream(form)) = ctx.form.and_then(|f| pdf.doc.objects.get(&f)) else {
            bail!("This element is stored in a way that cannot be edited");
        };
        let mut dict = form.dict.clone();
        for key in [&b"Filter"[..], b"DecodeParms", b"Length"] {
            dict.remove(key);
        }
        let data = redact::without_idle_fonts(data);
        dict.set("Resources", redact::without_unused(pdf, &data, resources));
        if let Some(reach) = &edit.reach {
            grow_box(pdf, &mut dict, ctx, reach);
        }
        let mut st = Stream::new(dict, data);
        let _ = st.compress();
        let id = pdf.add(st);
        let to = edits.entry(parent).or_default();
        let skip = to.added.iter().filter(|r| r.category == Category::XObject).count();
        let name = free_name(pdf, &scene.streams[parent].resources, Category::XObject, "EdX", id, skip);
        let mut call = vec![];
        if content == Content::OnlyEdits {
            call.extend_from_slice(b"q\n");
            State::at(&scene.streams[parent], op, &scene.page_box).replay(&mut call, &scene.streams[parent], 0.., Replay::WithoutClips);
        }
        put_name(&mut call, &name);
        call.extend_from_slice(if content == Content::OnlyEdits { b"Do\nQ\n" } else { b"Do\n" });
        to.ops.push(Replacement { op, bytes: call });
        to.added.push(NewResource { category: Category::XObject, name, object: id });
        if let Some(reach) = &edit.reach {
            to.reaches(&reach.corners());
        }
    }
    // Nothing changes.
    let page = &scene.streams[0];
    let data = match content {
        Content::Whole => splice(page, vec![]),
        Content::OnlyEdits => vec![],
    };
    Ok((data, page.resources.clone()))
}

/// A form shows nothing outside its box, so that has to include what was moved.
fn grow_box(pdf: &Pdf, form: &mut Dictionary, ctx: &StreamCtx, reach: &Bounds) {
    let Some(inverse) = ctx.base.invert() else { return };
    let Some([x0, y0, x1, y1]) = pdf.doc.numbers(form, b"BBox") else { return };
    let mut all = Bounds::EMPTY;
    all.add(&[(x0, y0), (x1, y1)]);
    let before = all;
    all.add(&reach.corners().map(|p| inverse.apply(p)));
    if all != before {
        form.set("BBox", [all.x0, all.y0, all.x1, all.y1].map(Object::Real).to_vec());
    }
}
