//! Interprets a page and finds the things a user can edit: lines of text
//! (made of runs and glyphs) and pictures, including those nested in forms.

use crate::document::{PageBox, PageContent, Pdf, Resolve, name_of, num_of};
use crate::flow::{LineFacts, facts_of, paragraph};
use crate::font::{Code, Font, UNKNOWN};
use crate::geom::{Affine, Point, Quad, quad_center, quad_contains, quad_of};
use crate::group::Group;
use crate::lexer::{Op, Token, parse};
use crate::pdfium::StdWidths;
use crate::shape::{self, Shape};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;

/// Red, green and blue, from 0 to 1, as the numbers are in the PDF.
pub type Rgb = [f32; 3];

/// An operator in one of [`Scene::streams`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpRef {
    pub stream: usize,
    pub op: usize,
}

/// A content stream: the page itself or a form nested in it.
pub struct StreamCtx {
    pub data: Vec<u8>,
    pub ops: Vec<Op>,
    pub resources: Dictionary,
    /// The `Do` operator that shows it, in the containing stream.
    pub parent: Option<OpRef>,
    pub form: Option<ObjectId>,
    /// This stream's coordinates → page coordinates.
    pub base: Affine,
    /// Rough visible area in page space.
    pub area: Bounds,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Item {
    Glyph(Code),
    /// Position adjustment from a `TJ` array (1/1000 em, positive = left).
    Adjust(f64),
}

/// Marks text that begins behind typed line breaks; their number follows. The
/// page looks the same without it, but nobody could tell any more that the lines
/// belong together.
pub const BREAK_MARK: &[u8] = b"EdBreak";

/// Marks text in a box whose width was chosen. A PDF does not know such boxes,
/// and short lines do not show how wide theirs is.
pub const BOX_MARK: &[u8] = b"EdBox";

/// Marks text that was recognized in a scan with the number of its line. Columns of a
/// table can be so close to each other that they would look like a single line.
pub const SCAN_MARK: &[u8] = b"EdScan";

/// Marks text that goes on with the word at the end of the line above. It was too long
/// for one line, and without this, nobody could tell that no space is between them.
pub const WORD_MARK: &[u8] = b"EdWord";

/// In pictures of paper on top of letters in a scan that have become real text.
/// They belong to the scan, so they cannot be selected and never move.
pub const PATCH: &[u8] = b"PdfEditor_Patch";

/// The box some text is in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextBox {
    /// All text of the box has the same number.
    pub id: u32,
    /// In parts of the font size, so that it grows with the letters.
    pub width: f64,
}

impl TextBox {
    /// The name in the content of the page, after [`BOX_MARK`].
    pub fn name(&self) -> String {
        format!("{}_{:.0}", self.id, self.width * 1000.0)
    }

    fn parse(name: &[u8]) -> Option<TextBox> {
        let (id, width) = std::str::from_utf8(name).ok()?.split_once('_')?;
        let width = width.parse::<u32>().ok().filter(|w| *w > 0)?;
        Some(TextBox { id: id.parse().ok()?, width: width as f64 / 1000.0 })
    }
}

/// What the marks in front of some text say.
#[derive(Default)]
struct Marks {
    ops: Vec<usize>,
    breaks: usize,
    continues_word: bool,
    text_box: Option<TextBox>,
    scan_line: Option<u32>,
}

/// The text shown by one operator.
#[derive(Clone)]
pub struct Run {
    pub stream: usize,
    pub op: usize,
    /// Number of typed line breaks in front.
    pub breaks: usize,
    /// See [`WORD_MARK`].
    pub continues_word: bool,
    pub text_box: Option<TextBox>,
    /// See [`SCAN_MARK`].
    pub scan_line: Option<u32>,
    /// The operators that say so.
    pub marks: Vec<usize>,
    pub font: usize,
    /// Resource name of the font.
    pub font_name: Vec<u8>,
    pub size: f64,
    pub char_space: f64,
    pub word_space: f64,
    /// Horizontal scaling, 1.0 = 100 %.
    pub h_scale: f64,
    pub rise: f64,
    pub line_matrix: Affine,
    /// Distance from the line matrix origin to this run, in text space.
    pub x_before: f64,
    pub items: Vec<Item>,
    /// The spacing (letters, words) that is set in the file, if it was so wide that it
    /// became a part of the `items`, see [`with_gaps`].
    pub spacing_in_file: Option<(f64, f64)>,
    pub width: f64,
    pub ctm: Affine,
    pub color: Option<Rgb>,
}

impl Run {
    pub fn advance(&self, fonts: &[Font], item: &Item) -> f64 {
        match item {
            Item::Glyph(c) => {
                let word = if c.takes_word_space() { self.word_space } else { 0.0 };
                (fonts[self.font].width(*c) / 1000.0 * self.size + self.char_space + word) * self.h_scale
            }
            Item::Adjust(a) => -a / 1000.0 * self.size * self.h_scale,
        }
    }

    /// Between the letters, and what is added to that for a space.
    pub fn spacing(&self) -> (f64, f64) {
        (self.char_space, self.word_space)
    }

    /// Width up to the end of the last letter. Some programs jump to the end of
    /// the line behind every single letter, which nobody can see.
    pub fn visible_width(&self, fonts: &[Font]) -> f64 {
        let behind = self.items.last().filter(|i| matches!(i, Item::Adjust(_)));
        self.width - behind.map_or(0.0, |i| self.advance(fonts, i).max(0.0))
    }

    /// How long something of length 1 in text space is along the baseline, in points.
    pub fn scale(&self) -> f64 {
        let m = self.matrix_at(0.0);
        m.a.hypot(m.b)
    }

    /// Font size as it appears on the page: how high the letters are.
    pub fn visible_size(&self) -> f64 {
        (self.matrix_at(0.0).det() / self.scale() * self.size).abs()
    }

    /// The font size along the baseline instead. It differs from the visible size if the
    /// letters are stretched. The widths of text boxes are saved in parts of this.
    pub fn em_along_line(&self) -> f64 {
        (self.scale() * self.size).abs()
    }

    /// Text space at offset `x` into the run → page space.
    pub fn matrix_at(&self, x: f64) -> Affine {
        Affine::translate(self.x_before + x, 0.0).then(&self.line_matrix).then(&self.ctm)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// `items[item]` of `line.runs[run]`, either a glyph or a word gap.
    InRun { run: usize, item: usize },
    /// Word gap between `line.runs[run - 1]` and `line.runs[run]`.
    Before { run: usize },
}

/// The smallest selectable piece: one glyph or one gap between words.
#[derive(Clone, Debug)]
pub struct Unit {
    pub text: String,
    /// Extent along the baseline, in points from the line's origin.
    pub x0: f64,
    pub x1: f64,
    pub place: Place,
}

impl Unit {
    pub fn is_space(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// Runs that sit next to each other on one baseline.
pub struct Line {
    /// Indices into [`Scene::runs`], left to right.
    pub runs: Vec<usize>,
    /// Start of each run along the baseline, parallel to `runs`.
    pub run_x: Vec<f64>,
    pub units: Vec<Unit>,
    /// Origin at the start of the baseline, x along it, unscaled points.
    pub frame: Affine,
    /// Font size as it appears on the page.
    pub size: f64,
    pub ascent: f64,
    pub descent: f64,
}

pub struct Picture {
    pub stream: usize,
    pub op: usize,
    /// Unit square → page.
    pub matrix: Affine,
    /// It only hides what a scan shows, see [`PATCH`].
    pub is_patch: bool,
}

/// Lines, boxes and other shapes, or pieces of them, see [`Shape`].
pub struct Drawing {
    pub stream: usize,
    /// The operators from the start of the path to the one that paints it.
    pub ops: Range<usize>,
    /// Extent in page space.
    pub area: Bounds,
    /// A white area, which usually nobody can see.
    pub is_white: bool,
    /// How the path is painted. `None` for what has no path.
    pub paint: Option<Paint>,
}

impl Drawing {
    /// Whether anything of it is on the page and not clipped away.
    pub fn is_visible(&self) -> bool {
        self.area.x1 > self.area.x0 && self.area.y1 > self.area.y0
    }
}

pub struct Paint {
    /// Coordinates of the path → page.
    pub ctm: Affine,
    /// Extent of the path in page space, also where it is clipped.
    pub extent: Bounds,
    /// Black if the color is unknown.
    pub fill: Option<Rgb>,
    pub stroke: Option<Rgb>,
    /// Of the stroke, in page space.
    pub thickness: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Selection {
    Text { line: usize, units: Range<usize> },
    /// Whole lines that belong together, from top to bottom.
    Paragraph(Vec<usize>),
    Picture(usize),
    /// The pieces of a line, box or other shape.
    Drawing(Vec<usize>),
    /// Everything in an area.
    Group(Group),
}

impl Selection {
    pub fn is_text(&self) -> bool {
        matches!(self, Selection::Text { .. } | Selection::Paragraph(_))
    }
}

/// How much text one click selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Granularity {
    Paragraph,
    Line,
    Word,
    Letter,
}

pub struct Scene {
    pub page: ObjectId,
    pub page_box: PageBox,
    /// False if a part of the page is damaged and missing here.
    pub complete: bool,
    pub streams: Vec<StreamCtx>,
    pub fonts: Vec<Font>,
    pub runs: Vec<Run>,
    pub lines: Vec<Line>,
    /// Invisible text on top of a scanned page, which says what is in the picture.
    /// It can be found, but has to become real text to be edited.
    pub scanned: Vec<Run>,
    /// The lines of it.
    pub scanned_lines: Vec<Line>,
    /// All other text that cannot be seen, for example because it is cut off.
    pub hidden: Vec<Run>,
    /// Pictures that are cut off completely.
    pub hidden_pictures: Vec<Picture>,
    /// There is something of which it is not known what it shows, or where.
    pub has_unknown: bool,
    pub pictures: Vec<Picture>,
    pub drawings: Vec<Drawing>,
    /// The paragraphs of the lines somebody has asked for, see [`Scene::paragraph`].
    paragraphs: RefCell<HashMap<usize, Vec<usize>>>,
    /// See [`Scene::facts`].
    facts: OnceCell<Vec<LineFacts>>,
}

#[derive(Clone)]
struct TextState {
    font: Option<(usize, Vec<u8>)>,
    size: f64,
    char_space: f64,
    word_space: f64,
    h_scale: f64,
    leading: f64,
    rise: f64,
    mode: i64,
}

/// What the numbers of a color with a single component mean.
#[derive(Clone, Copy)]
enum Scale {
    /// More is brighter.
    Light,
    /// The amount of a special ink: more is darker.
    Ink,
}

/// The current color for areas and letters, or for lines.
#[derive(Clone, Copy)]
struct Paintbrush {
    /// `None` if it is not known.
    color: Option<Rgb>,
    scale: Scale,
}

impl Paintbrush {
    const BLACK: Paintbrush = Paintbrush { color: Some([0.0; 3]), scale: Scale::Light };

    /// After an operator that sets a color in one of the usual color spaces.
    fn set_by(op: &Op) -> Self {
        Paintbrush { color: color_of(op, Scale::Light), scale: Scale::Light }
    }
}

#[derive(Clone)]
struct Gfx {
    ctm: Affine,
    text: TextState,
    fill: Paintbrush,
    stroke: Paintbrush,
    line_width: f64,
    /// Rough visible area in page space; content outside cannot be selected.
    clip: Bounds,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Bounds {
    pub const EMPTY: Bounds = Bounds { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };

    pub fn corners(&self) -> Quad {
        quad_of(&Affine::IDENTITY, self.x0, self.y0, self.x1, self.y1)
    }

    pub fn add(&mut self, points: &[Point]) {
        for (x, y) in points {
            (self.x0, self.x1) = (self.x0.min(*x), self.x1.max(*x));
            (self.y0, self.y1) = (self.y0.min(*y), self.y1.max(*y));
        }
    }

    pub fn intersect(&self, o: &Bounds) -> Bounds {
        Bounds {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        }
    }

    fn shows(&self, quad: &Quad) -> bool {
        let mut b = Bounds::EMPTY;
        b.add(quad);
        let v = self.intersect(&b);
        v.x1 - v.x0 > 0.0 && v.y1 - v.y0 > 0.0
    }
}

struct Builder<'a> {
    doc: &'a Document,
    std: &'a StdWidths,
    font_ids: HashMap<(Option<ObjectId>, usize, Vec<u8>), usize>,
    scene: Scene,
}

/// Limits for files that nest or repeat forms excessively.
const MAX_FORM_DEPTH: usize = 12;
const MAX_STREAMS: usize = 3000;

impl Scene {
    pub fn build(pdf: &Pdf, page: ObjectId, std: &StdWidths) -> Scene {
        let doc = &pdf.doc;
        let resources = doc
            .look(pdf.page_dict(page), b"Resources")
            .and_then(|o| o.as_dict().ok())
            .cloned()
            .unwrap_or_default();
        let PageContent { data, complete } = pdf.page_content(page);
        let mut b = Builder {
            doc,
            std,
            font_ids: HashMap::new(),
            scene: Scene {
                page,
                page_box: pdf.page_box(page),
                complete,
                streams: vec![],
                fonts: vec![],
                runs: vec![],
                lines: vec![],
                scanned: vec![],
                scanned_lines: vec![],
                hidden: vec![],
                hidden_pictures: vec![],
                has_unknown: false,
                pictures: vec![],
                drawings: vec![],
                paragraphs: RefCell::default(),
                facts: OnceCell::new(),
            },
        };
        let gfx = Gfx {
            ctm: Affine::IDENTITY,
            text: TextState {
                font: None,
                size: 0.0,
                char_space: 0.0,
                word_space: 0.0,
                h_scale: 1.0,
                leading: 0.0,
                rise: 0.0,
                mode: 0,
            },
            fill: Paintbrush::BLACK,
            stroke: Paintbrush::BLACK,
            line_width: 1.0,
            clip: Bounds {
                x0: b.scene.page_box.x0,
                y0: b.scene.page_box.y0,
                x1: b.scene.page_box.x1,
                y1: b.scene.page_box.y1,
            },
        };
        b.stream(data, resources, None, None, gfx, 0);
        let mut scene = b.scene;
        scene.lines = scene.lines_of(&scene.runs);
        scene.scanned_lines = scene.lines_of(&scene.scanned);
        scene
    }

    pub fn text(&self, line: usize, units: Range<usize>) -> String {
        self.lines[line].units[units].iter().map(|u| &u.text[..]).collect()
    }

    /// What is needed again and again to find out which lines belong together.
    pub(crate) fn facts(&self) -> &[LineFacts] {
        self.facts.get_or_init(|| facts_of(self))
    }

    /// Number of typed line breaks between a line and the one above, if that is
    /// known.
    pub fn breaks(&self, line: usize) -> usize {
        self.lines[line].runs.iter().map(|r| self.runs[*r].breaks).max().unwrap_or(0)
    }

    /// Whether a line begins in the middle of a word that was too long for the one above.
    pub fn continues_word(&self, line: usize) -> bool {
        self.lines[line].runs.first().is_some_and(|r| self.runs[*r].continues_word)
    }

    /// The box a line is in, if its width was chosen.
    pub fn text_box(&self, line: usize) -> Option<TextBox> {
        self.lines[line].runs.iter().find_map(|r| self.runs[*r].text_box)
    }

    /// Width of that box in points.
    pub fn box_width(&self, line: usize) -> Option<f64> {
        let run = self.lines[line].runs.iter().map(|r| &self.runs[*r]).find(|r| r.text_box.is_some())?;
        Some(run.text_box?.width * run.em_along_line())
    }

    /// Whether every letter in the range has a known meaning.
    pub fn is_readable(&self, line: usize) -> bool {
        self.lines[line].units.iter().all(|u| u.text != UNKNOWN)
    }

    /// First run touched by a selection.
    pub fn run_of(&self, line: usize, units: &Range<usize>) -> &Run {
        let l = &self.lines[line];
        let run = match l.units[units.start.min(l.units.len() - 1)].place {
            Place::InRun { run, .. } | Place::Before { run } => run,
        };
        &self.runs[l.runs[run]]
    }

    /// The selected text: ranges of units in lines.
    pub fn parts(&self, sel: &Selection) -> Vec<(usize, Range<usize>)> {
        match sel {
            Selection::Text { line, units } => vec![(*line, units.clone())],
            Selection::Paragraph(lines) => lines.iter().map(|l| (*l, 0..self.lines[*l].units.len())).collect(),
            Selection::Picture(_) | Selection::Drawing(_) => vec![],
            Selection::Group(group) => group.text.clone(),
        }
    }

    /// The outlines of all that is selected, those of text line by line.
    pub fn quads(&self, sel: &Selection) -> Vec<Quad> {
        let text = self.parts(sel).into_iter().map(|(line, units)| self.quad(&Selection::Text { line, units }));
        let mut out: Vec<Quad> = text.collect();
        match sel {
            Selection::Picture(_) | Selection::Drawing(_) => out.push(self.quad(sel)),
            Selection::Group(group) => {
                out.extend(group.pictures.iter().map(|i| self.quad(&Selection::Picture(*i))));
                out.extend(group.drawings.iter().map(|i| self.drawings[*i].area.corners()));
            }
            Selection::Text { .. } | Selection::Paragraph(_) => {}
        }
        out
    }

    pub fn quad(&self, sel: &Selection) -> Quad {
        match sel {
            Selection::Paragraph(lines) => {
                let frame = &self.lines[lines[0]].frame;
                let inverse = frame.invert().unwrap_or(Affine::IDENTITY);
                let mut b = Bounds::EMPTY;
                for (line, units) in self.parts(sel) {
                    b.add(&self.quad(&Selection::Text { line, units }).map(|p| inverse.apply(p)));
                }
                quad_of(frame, b.x0, b.y0, b.x1, b.y1)
            }
            Selection::Picture(i) => quad_of(&self.pictures[*i].matrix, 0.0, 0.0, 1.0, 1.0),
            Selection::Drawing(all) => {
                Shape::of(self, all).map_or_else(|| self.drawings[all[0]].area.corners(), |s| s.quad())
            }
            Selection::Group(_) => {
                // Upright as displayed.
                let frame = Affine::rotate_deg(self.page_box.rotate as f64);
                let inverse = frame.invert().unwrap_or(Affine::IDENTITY);
                let mut b = Bounds::EMPTY;
                self.quads(sel).iter().for_each(|q| b.add(&q.map(|p| inverse.apply(p))));
                quad_of(&frame, b.x0, b.y0, b.x1, b.y1)
            }
            Selection::Text { line, units } => {
                let l = &self.lines[*line];
                let (x0, x1) = l.extent(units);
                quad_of(&l.frame, x0, l.descent * l.size, x1, l.ascent * l.size)
            }
        }
    }

    pub fn is_valid(&self, sel: &Selection) -> bool {
        match sel {
            Selection::Picture(i) => *i < self.pictures.len(),
            Selection::Drawing(all) => {
                !all.is_empty() && all.iter().all(|i| self.drawings.get(*i).is_some_and(|d| d.paint.is_some()))
            }
            Selection::Paragraph(lines) => !lines.is_empty() && lines.iter().all(|l| *l < self.lines.len()),
            Selection::Text { line, units } => {
                units.start < units.end && self.lines.get(*line).is_some_and(|l| units.end <= l.units.len())
            }
            Selection::Group(group) => {
                let is_there = |(line, units): &(usize, Range<usize>)| {
                    self.is_valid(&Selection::Text { line: *line, units: units.clone() })
                };
                !group.is_empty()
                    && group.text.iter().all(is_there)
                    && group.pictures.iter().all(|i| *i < self.pictures.len())
                    && group.drawings.iter().all(|i| *i < self.drawings.len())
            }
        }
    }

    /// The lines of the paragraph or list a line belongs to. That takes long on
    /// pages with very much text, so it is only found out once.
    pub fn paragraph(&self, line: usize) -> Vec<usize> {
        if let Some(lines) = self.paragraphs.borrow().get(&line) {
            return lines.clone();
        }
        let lines = paragraph(self, line);
        self.paragraphs.borrow_mut().insert(line, lines.clone());
        lines
    }

    /// What is under a point (page space)? Text wins over the pictures and
    /// shapes behind it; among those the topmost wins.
    pub fn hit(&self, p: Point, g: Granularity, slack: f64) -> Option<Selection> {
        for (i, l) in self.lines.iter().enumerate().rev() {
            let all = Selection::Text { line: i, units: 0..l.units.len() };
            if !quad_contains(&self.quad(&all), p, slack) {
                continue;
            }
            let x = l.frame.invert()?.apply(p).0;
            let at = l.units.iter().position(|u| x < u.x1).unwrap_or(l.units.len() - 1);
            let units = match g {
                Granularity::Paragraph => return Some(Selection::Paragraph(self.paragraph(i))),
                Granularity::Line => 0..l.units.len(),
                Granularity::Letter => at..at + 1,
                Granularity::Word => l.word_at(at),
            };
            return Some(Selection::Text { line: i, units });
        }
        shape::hit(self, p, slack)
    }

    /// The recognized line of a scan at a point (page space).
    pub fn scanned_at(&self, p: Point) -> Option<usize> {
        self.scanned_lines.iter().rposition(|l| quad_contains(&l.quad(), p, 0.0))
    }

    /// Find an element again after it was transformed and the page rebuilt.
    pub fn follow(&self, before: &Scene, old: &Selection, m: &Affine) -> Option<Selection> {
        let find = |s: &Selection| self.find_near(s, &before.quad(s).map(|p| m.apply(p)));
        if let Selection::Group(group) = old {
            // Whatever is moved off the page is not in the list of pictures any more.
            let is_same = self.pictures.len() == before.pictures.len() && self.drawings.len() == before.drawings.len();
            let mut text = vec![];
            for (line, units) in group.text.iter().filter(|_| is_same).cloned() {
                let Selection::Text { line, units } = find(&Selection::Text { line, units })? else { return None };
                text.push((line, units));
            }
            return is_same.then(|| Selection::Group(Group { text, ..group.clone() }));
        }
        let Selection::Paragraph(_) = old else { return find(old) };
        let mut lines = vec![];
        for (line, units) in before.parts(old) {
            match find(&Selection::Text { line, units })? {
                Selection::Text { line, units } if units.len() == self.lines[line].units.len() => lines.push(line),
                // It became a part of other text.
                _ => return None,
            }
        }
        Some(Selection::Paragraph(lines))
    }

    /// Find an edited element again after the page was rebuilt.
    pub fn find_near(&self, old: &Selection, quad: &Quad) -> Option<Selection> {
        let dist = |a: Point, b: Point| (a.0 - b.0).hypot(a.1 - b.1);
        match old {
            // Editing never changes the order of pictures and shapes.
            Selection::Picture(_) | Selection::Group(_) => self.is_valid(old).then(|| old.clone()),
            Selection::Drawing(all) => {
                (self.is_valid(old) && shape::is_at(self, all, quad)).then(|| old.clone())
            }
            _ => {
                let mut best: Option<(f64, Selection)> = None;
                for (i, l) in self.lines.iter().enumerate() {
                    let size = l.size.max(1.0);
                    let edge = |x: f64| l.frame.apply((x, l.descent * l.size));
                    // Compare baselines corners, so size and angle count as well.
                    let near = |target, f: fn(&Unit) -> f64| {
                        (0..l.units.len())
                            .map(|u| (dist(edge(f(&l.units[u])), target), u))
                            .min_by(|a, b| a.0.total_cmp(&b.0))
                    };
                    let (Some((d0, a)), Some((d1, b))) =
                        (near(quad[0], |u| u.x0), near(quad[1], |u| u.x1))
                    else {
                        continue;
                    };
                    let score = d0 + d1;
                    if a <= b && score < size && best.as_ref().is_none_or(|(s, _)| score < *s) {
                        best = Some((score, Selection::Text { line: i, units: a..b + 1 }));
                    }
                }
                best.map(|(_, s)| s)
            }
        }
    }

    pub fn center(&self, sel: &Selection) -> Point {
        quad_center(&self.quad(sel))
    }

    /// Current rotation as seen on screen: degrees, counter-clockwise.
    pub fn angle(&self, sel: &Selection) -> f64 {
        let m = match sel {
            Selection::Picture(i) => self.pictures[*i].matrix,
            Selection::Text { line, .. } => self.lines[*line].frame,
            Selection::Paragraph(lines) => self.lines[lines[0]].frame,
            Selection::Drawing(all) => Shape::of(self, all).map_or(Affine::IDENTITY, |s| s.frame),
            Selection::Group(_) => Affine::rotate_deg(self.page_box.rotate as f64),
        };
        let a = m.angle_deg() - self.page_box.rotate as f64;
        // Keep the value in (-180, 180] and hide float noise.
        let a = 180.0 - (180.0 - a).rem_euclid(360.0);
        (a * 1e4).round() / 1e4 + 0.0
    }

    // ---- grouping --------------------------------------------------------

    /// Puts text together that is on the same line.
    fn lines_of(&self, runs: &[Run]) -> Vec<Line> {
        struct Open {
            stream: usize,
            scan_line: Option<u32>,
            /// Runs, and where they start.
            members: Vec<(usize, f64)>,
            /// Where they end, with and without a jump behind the last letter.
            ends: [f64; 2],
            frame: Affine,
            inverse: Affine,
            size: f64,
        }
        let mut open: Vec<Open> = vec![];
        for (i, run) in runs.iter().enumerate() {
            let (m, len) = (run.matrix_at(0.0), run.scale());
            if len.is_nan() || len <= 1e-9 || m.det().abs() < 1e-12 {
                continue;
            }
            let (ux, uy) = (m.a / len, m.b / len);
            let flip = if m.det() * run.size < 0.0 { -1.0 } else { 1.0 };
            let origin = m.apply((0.0, run.rise));
            let frame = Affine::new(ux, uy, -uy * flip, ux * flip, origin.0, origin.1);
            let size = run.visible_size();
            let widths = [run.width, run.visible_width(&self.fonts)].map(|w| w * len);
            let Some(inverse) = frame.invert() else { continue };

            // Only recent lines matter; that keeps huge pages fast.
            let home = open.iter_mut().rev().take(60).find_map(|l| {
                let same_dir = (l.frame.a * ux + l.frame.b * uy) > 0.99995 && l.frame.det() * flip > 0.0;
                if l.stream != run.stream || l.scan_line != run.scan_line || !same_dir {
                    return None;
                }
                let (x, y) = l.inverse.apply(origin);
                let em = l.size.max(size);
                if y.abs() > 0.3 * em || l.size.min(size) < 0.45 * em {
                    return None;
                }
                let start = l.members.iter().map(|m| m.1).fold(f64::MAX, f64::min);
                let near = |gap: f64| (-0.35 * em..1.0 * em).contains(&gap);
                let is_behind = l.ends.iter().any(|end| near(x - end));
                let is_in_front = widths.iter().any(|w| near(start - (x + w)));
                (is_behind || is_in_front).then_some((l, x))
            });
            match home {
                Some((l, x)) => {
                    l.members.push((i, x));
                    l.ends = [0, 1].map(|k| l.ends[k].max(x + widths[k]));
                }
                None => open.push(Open {
                    stream: run.stream,
                    scan_line: run.scan_line,
                    members: vec![(i, 0.0)],
                    ends: widths,
                    frame,
                    inverse,
                    size,
                }),
            }
        }
        open.into_iter()
            .filter_map(|mut o| {
                o.members.sort_by(|a, b| a.1.total_cmp(&b.1));
                self.finish_line(runs, o.members, o.frame, o.size)
            })
            .collect()
    }

    fn finish_line(&self, runs: &[Run], members: Vec<(usize, f64)>, frame: Affine, size: f64) -> Option<Line> {
        let mut units: Vec<Unit> = vec![];
        let ends_with_space = |u: &[Unit]| u.last().is_none_or(|u: &Unit| u.text.ends_with(' '));
        for (ri, &(run_index, start)) in members.iter().enumerate() {
            let run = &runs[run_index];
            let scale = run.scale();
            let mut x = start;
            if let Some(last) = units.last().map(|u| u.x1) {
                let next_is_space = run.items.iter().find_map(|i| match i {
                    Item::Glyph(c) => Some(self.fonts[run.font].text(*c).starts_with(' ')),
                    _ => None,
                });
                if x - last > 0.15 * size && !ends_with_space(&units) && next_is_space == Some(false) {
                    let place = Place::Before { run: ri };
                    units.push(Unit { text: " ".into(), x0: last, x1: x, place });
                }
            }
            for (ii, item) in run.items.iter().enumerate() {
                let next = x + run.advance(&self.fonts, item) * scale;
                let place = Place::InRun { run: ri, item: ii };
                match item {
                    Item::Glyph(c) => {
                        let text = self.fonts[run.font].text(*c).to_string();
                        units.push(Unit { text, x0: x, x1: next, place });
                    }
                    // Many PDFs have no space characters, only gaps.
                    Item::Adjust(_) if next - x > 0.18 * size => {
                        let before_space = match run.items.get(ii + 1) {
                            Some(Item::Glyph(c)) => self.fonts[run.font].text(*c).starts_with(' '),
                            _ => true,
                        };
                        if !ends_with_space(&units) && !before_space {
                            units.push(Unit { text: " ".into(), x0: x, x1: next, place });
                        }
                    }
                    Item::Adjust(_) => {}
                }
                x = next;
            }
        }
        // Pure white space is nothing anybody wants to click on.
        if units.iter().all(Unit::is_space) {
            return None;
        }
        let first = &self.fonts[runs[members[0].0].font];
        Some(Line {
            runs: members.iter().map(|m| m.0).collect(),
            run_x: members.iter().map(|m| m.1).collect(),
            units,
            frame,
            size,
            ascent: first.ascent,
            descent: first.descent,
        })
    }
}

impl Line {
    /// Outline of the whole line, in page space.
    pub fn quad(&self) -> Quad {
        let (x0, x1) = self.extent(&(0..self.units.len()));
        quad_of(&self.frame, x0, self.descent * self.size, x1, self.ascent * self.size)
    }

    pub fn extent(&self, units: &Range<usize>) -> (f64, f64) {
        let u = &self.units[units.clone()];
        let x0 = u.iter().map(|u| u.x0.min(u.x1)).fold(f64::MAX, f64::min);
        let x1 = u.iter().map(|u| u.x1.max(u.x0)).fold(f64::MIN, f64::max);
        (x0, x1)
    }

    /// The word around a unit, or just the gap if the unit is one.
    pub fn word_at(&self, at: usize) -> Range<usize> {
        let kind = self.units[at].is_space();
        let same = |u: &Unit| u.is_space() == kind;
        let start = self.units[..at].iter().rposition(|u| !same(u)).map_or(0, |i| i + 1);
        let end = self.units[at..].iter().position(|u| !same(u)).map_or(self.units.len(), |i| at + i);
        start..end
    }
}

/// The same with the spacing as a gap behind every letter. Some programs set the gap
/// between two columns as the spacing and take it back behind all other letters. The
/// last one would be that much wider, and so would everything that is typed.
fn with_gaps(items: Vec<Item>, t: &TextState) -> Vec<Item> {
    let mut out: Vec<Item> = vec![];
    for item in items {
        match (item, out.last_mut()) {
            // A gap is always a single item.
            (Item::Adjust(more), Some(Item::Adjust(gap))) => *gap += more,
            (Item::Adjust(_), _) => out.push(item),
            (Item::Glyph(c), _) => {
                let word = if c.takes_word_space() { t.word_space } else { 0.0 };
                out.extend([item, Item::Adjust(-1000.0 * (t.char_space + word) / t.size)]);
            }
        }
    }
    out
}

impl Builder<'_> {
    fn font(&mut self, stream: usize, name: &[u8]) -> Option<usize> {
        let doc = self.doc;
        let fonts = doc.look(&self.scene.streams[stream].resources, b"Font")?.as_dict().ok()?.clone();
        let entry = fonts.get(name).ok()?;
        // The same font object is loaded once, wherever it is used.
        let key = match entry.as_reference() {
            Ok(id) => (Some(id), 0, vec![]),
            Err(_) => (None, stream, name.to_vec()),
        };
        if let Some(i) = self.font_ids.get(&key) {
            return Some(*i);
        }
        let mut font = Font::load(doc, doc.dict(entry)?, self.std);
        font.object = entry.as_reference().ok();
        self.scene.fonts.push(font);
        self.font_ids.insert(key, self.scene.fonts.len() - 1);
        Some(self.scene.fonts.len() - 1)
    }

    fn stream(
        &mut self,
        data: Vec<u8>,
        resources: Dictionary,
        parent: Option<OpRef>,
        form: Option<ObjectId>,
        mut g: Gfx,
        depth: usize,
    ) {
        let me = self.scene.streams.len();
        let ops = parse(&data);
        self.scene.streams.push(StreamCtx { data, ops: vec![], resources, parent, form, base: g.ctm, area: g.clip });
        let mut stack: Vec<Gfx> = vec![];
        let mut tlm = Affine::IDENTITY;
        // Distance moved since `tlm`; `None` once an undecodable font was used.
        let mut x: Option<f64> = Some(0.0);
        // Extent of the path being built, and whether it will become a clip.
        let (mut path, mut is_clip) = (Bounds::EMPTY, false);
        let mut path_start = None;
        let mut marks = Marks::default();

        for (oi, op) in ops.iter().enumerate() {
            let mut next_line = |tx: f64, ty: f64, x: &mut Option<f64>| {
                tlm = Affine::translate(tx, ty).then(&tlm);
                *x = Some(0.0);
            };
            match &op.name[..] {
                b"q" => {
                    if stack.len() < 10_000 {
                        stack.push(g.clone());
                    }
                }
                b"Q" => {
                    if let Some(old) = stack.pop() {
                        g = old;
                    }
                }
                b"cm" => {
                    if let Some([a, b, c, d, e, f]) = op.nums() {
                        g.ctm = Affine::new(a, b, c, d, e, f).then(&g.ctm);
                    }
                }
                b"m" | b"l" | b"c" | b"v" | b"y" => {
                    path_start.get_or_insert(oi);
                    let n: Vec<f64> = op.args.iter().filter_map(Token::num).collect();
                    for p in n.as_chunks::<2>().0 {
                        path.add(&[g.ctm.apply((p[0], p[1]))]);
                    }
                }
                b"re" => {
                    path_start.get_or_insert(oi);
                    if let Some([x, y, w, h]) = op.nums() {
                        path.add(&quad_of(&g.ctm, x, y, x + w, y + h));
                    }
                }
                b"W" | b"W*" => is_clip = true,
                b"n" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                    let start = path_start.take();
                    if std::mem::take(&mut is_clip) {
                        g.clip = g.clip.intersect(&path);
                    } else if let Some(start) = start.filter(|_| op.name != b"n") {
                        let fills = !matches!(&op.name[..], b"S" | b"s");
                        let strokes = !matches!(&op.name[..], b"f" | b"F" | b"f*");
                        let paint = Paint {
                            ctm: g.ctm,
                            extent: path,
                            fill: fills.then(|| g.fill.color.unwrap_or_default()),
                            stroke: strokes.then(|| g.stroke.color.unwrap_or_default()),
                            // A line of width 0 is as thin as the screen allows.
                            thickness: (g.line_width * g.ctm.det().abs().sqrt()).max(0.1),
                        };
                        self.drawing(me, start..oi + 1, Some(paint), &g);
                    }
                    path = Bounds::EMPTY;
                }
                b"BT" => {
                    tlm = Affine::IDENTITY;
                    x = Some(0.0);
                }
                b"Tc" => g.text.char_space = op.nums::<1>().map_or(0.0, |n| n[0]),
                b"Tw" => g.text.word_space = op.nums::<1>().map_or(0.0, |n| n[0]),
                b"Tz" => g.text.h_scale = op.nums::<1>().map_or(1.0, |n| n[0] / 100.0),
                b"TL" => g.text.leading = op.nums::<1>().map_or(0.0, |n| n[0]),
                b"Ts" => g.text.rise = op.nums::<1>().map_or(0.0, |n| n[0]),
                b"Tr" => g.text.mode = op.nums::<1>().map_or(0, |n| n[0] as i64),
                b"Tf" => {
                    g.text.size = op.nums::<1>().map_or(0.0, |n| n[0]);
                    let name = op.name_arg().unwrap_or_default().to_vec();
                    g.text.font = self.font(me, &name).map(|f| (f, name));
                }
                b"gs" => {
                    let doc = self.doc;
                    let state = doc
                        .look(&self.scene.streams[me].resources, b"ExtGState")
                        .and_then(|o| doc.dict(o))
                        .and_then(|d| doc.look(d, op.name_arg()?))
                        .and_then(|o| doc.dict(o));
                    if state.is_some_and(|d| d.has(b"Font")) {
                        // Nameless font: rare enough to simply leave alone.
                        g.text.font = None;
                    }
                    if let Some(width) = state.and_then(|d| num_of(doc.look(d, b"LW"))) {
                        g.line_width = width;
                    }
                }
                b"Td" => {
                    if let Some([tx, ty]) = op.nums() {
                        next_line(tx, ty, &mut x);
                    }
                }
                b"TD" => {
                    if let Some([tx, ty]) = op.nums() {
                        g.text.leading = -ty;
                        next_line(tx, ty, &mut x);
                    }
                }
                b"Tm" => {
                    if let Some([a, b, c, d, e, f]) = op.nums() {
                        tlm = Affine::new(a, b, c, d, e, f);
                        x = Some(0.0);
                    }
                }
                b"T*" => next_line(0.0, -g.text.leading, &mut x),
                b"Tj" | b"TJ" | b"'" | b"\"" => {
                    if matches!(&op.name[..], b"'" | b"\"") {
                        next_line(0.0, -g.text.leading, &mut x);
                    }
                    if op.name == b"\""
                        && let (Some(Token::Num(w)), Some(Token::Num(c))) = (op.args.first(), op.args.get(1))
                    {
                        g.text.word_space = *w;
                        g.text.char_space = *c;
                    }
                    let (runs, scanned) = (self.scene.runs.len(), self.scene.scanned.len());
                    x = x.and_then(|x| self.show(me, oi, op, &g, tlm, x));
                    let marks = std::mem::take(&mut marks);
                    if let Some(run) = self.scene.runs.get_mut(runs).or(self.scene.scanned.get_mut(scanned)) {
                        (run.marks, run.breaks, run.text_box) = (marks.ops, marks.breaks, marks.text_box);
                        (run.continues_word, run.scan_line) = (marks.continues_word, marks.scan_line);
                    }
                }
                b"MP" => {
                    let name = op.name_arg().unwrap_or_default();
                    let number = |mark: &[u8]| std::str::from_utf8(name.strip_prefix(mark)?).ok()?.parse::<usize>().ok();
                    let count = number(BREAK_MARK);
                    let scan_line = number(SCAN_MARK).filter(|n| *n < 1_000_000);
                    if let Some(breaks) = count.filter(|n| (1..100).contains(n)) {
                        marks.ops.push(oi);
                        marks.breaks = breaks;
                    } else if let Some(text_box) = name.strip_prefix(BOX_MARK).and_then(TextBox::parse) {
                        marks.ops.push(oi);
                        marks.text_box = Some(text_box);
                    } else if let Some(line) = scan_line {
                        marks.ops.push(oi);
                        marks.scan_line = Some(line as u32);
                    } else if name == WORD_MARK {
                        marks.ops.push(oi);
                        marks.continues_word = true;
                    }
                }
                b"w" => g.line_width = op.nums::<1>().map_or(1.0, |n| n[0]),
                b"g" | b"rg" | b"k" => g.fill = Paintbrush::set_by(op),
                b"G" | b"RG" | b"K" => g.stroke = Paintbrush::set_by(op),
                b"cs" => g.fill = self.color_space(me, op),
                b"CS" => g.stroke = self.color_space(me, op),
                b"sc" | b"scn" => g.fill.color = color_of(op, g.fill.scale),
                b"SC" | b"SCN" => g.stroke.color = color_of(op, g.stroke.scale),
                b"sh" => self.drawing(me, oi..oi + 1, None, &g),
                b"BI" => self.picture(me, oi, &g, false),
                b"Do" => self.x_object(me, oi, op, &g, depth),
                _ => {}
            }
        }
        self.scene.streams[me].ops = ops;
    }

    /// Record one text operator; returns the new position on the line.
    fn show(&mut self, me: usize, oi: usize, op: &Op, g: &Gfx, tlm: Affine, x: f64) -> Option<f64> {
        let t = &g.text;
        // Set again below, once it is clear what this is.
        let had_unknown = std::mem::replace(&mut self.scene.has_unknown, true);
        let (font, font_name) = t.font.clone()?;
        if !self.scene.fonts[font].supported {
            return None;
        }
        self.scene.has_unknown = had_unknown || self.scene.fonts[font].is_drawn;
        let mut items = vec![];
        let mut push = |scene: &mut Scene, tok: &Token| match tok {
            Token::Str(s) => {
                for c in scene.fonts[font].decode(s) {
                    scene.has_unknown |= !scene.fonts[font].is_width_certain(c);
                    scene.fonts[font].mark_used(c);
                    items.push(Item::Glyph(c));
                }
            }
            // Merge neighbours, so a word gap is always a single item.
            Token::Num(n) => match items.last_mut() {
                Some(Item::Adjust(a)) => *a += n,
                _ => items.push(Item::Adjust(*n)),
            },
            _ => {}
        };
        match op.args.last() {
            Some(Token::Array(a)) => a.iter().for_each(|t| push(&mut self.scene, t)),
            Some(t) => push(&mut self.scene, t),
            None => {}
        }
        let is_too_wide = t.char_space.abs() > t.size.abs() && t.size.abs() > 1e-9;
        let (char_space, word_space) = if is_too_wide { (0.0, 0.0) } else { (t.char_space, t.word_space) };
        let items = if is_too_wide { with_gaps(items, t) } else { items };
        let mut run = Run {
            stream: me,
            op: oi,
            breaks: 0,
            continues_word: false,
            text_box: None,
            scan_line: None,
            marks: vec![],
            font,
            font_name,
            size: t.size,
            char_space,
            word_space,
            h_scale: t.h_scale,
            rise: t.rise,
            line_matrix: tlm,
            x_before: x,
            items,
            spacing_in_file: is_too_wide.then_some((t.char_space, t.word_space)),
            width: 0.0,
            ctm: g.ctm,
            color: g.fill.color,
        };
        run.width = run.items.iter().map(|i| run.advance(&self.scene.fonts, i)).sum();
        let end = x + run.width;
        let has_glyphs = run.items.iter().any(|i| matches!(i, Item::Glyph(_)));
        // Mode 3 is invisible text (an OCR layer over a scan), 4+ is clipping.
        let f = &self.scene.fonts[font];
        let (low, high) = (f.descent * t.size + t.rise, f.ascent * t.size + t.rise);
        let visible = g.clip.shows(&quad_of(&run.matrix_at(0.0), 0.0, low, run.width, high));
        match t.mode {
            0..=2 if has_glyphs && visible => self.scene.runs.push(run),
            3 if has_glyphs && visible => self.scene.scanned.push(run),
            _ if has_glyphs => self.scene.hidden.push(run),
            _ => {}
        }
        Some(end)
    }

    fn picture(&mut self, stream: usize, op: usize, g: &Gfx, is_patch: bool) {
        let is_visible = g.clip.shows(&quad_of(&g.ctm, 0.0, 0.0, 1.0, 1.0));
        let list = if is_visible { &mut self.scene.pictures } else { &mut self.scene.hidden_pictures };
        list.push(Picture { stream, op, matrix: g.ctm, is_patch });
    }

    /// The color after choosing a color space.
    fn color_space(&self, stream: usize, op: &Op) -> Paintbrush {
        let name = op.name_arg().unwrap_or_default();
        if matches!(name, b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK") {
            return Paintbrush::BLACK;
        }
        let spaces = self.doc.look(&self.scene.streams[stream].resources, b"ColorSpace").and_then(|o| self.doc.dict(o));
        let kind = match spaces.and_then(|d| self.doc.look(d, name)) {
            Some(Object::Array(a)) => name_of(a.first().map(|o| self.doc.deref(o))),
            _ => None,
        };
        let scale = if kind.as_deref() == Some("Separation") { Scale::Ink } else { Scale::Light };
        Paintbrush { color: None, scale }
    }

    fn drawing(&mut self, stream: usize, ops: Range<usize>, paint: Option<Paint>, g: &Gfx) {
        let extent = paint.as_ref().map_or(g.clip, |p| p.extent);
        let is_white = paint.as_ref().is_some_and(|p| p.stroke.is_none() && p.fill == Some([1.0; 3]));
        // Lines have a width, even if their path has none.
        const HALF: f64 = 0.25;
        let e = Bounds { x0: extent.x0 - HALF, y0: extent.y0 - HALF, x1: extent.x1 + HALF, y1: extent.y1 + HALF };
        // Also what cannot be seen, so that the order stays the same when a
        // piece of a shape gets moved off the page.
        self.scene.drawings.push(Drawing { stream, ops, area: e.intersect(&g.clip), is_white, paint });
    }

    fn x_object(&mut self, me: usize, oi: usize, op: &Op, g: &Gfx, depth: usize) {
        let doc = self.doc;
        let Some(name) = op.name_arg() else { return };
        let Some(entry) = doc
            .look(&self.scene.streams[me].resources, b"XObject")
            .and_then(|o| doc.dict(o))
            .and_then(|d| d.get(name).ok())
        else {
            return;
        };
        let id = entry.as_reference().ok();
        let Object::Stream(s) = doc.deref(entry) else { return };
        match name_of(doc.look(&s.dict, b"Subtype")).as_deref() {
            Some("Image") => {
                self.picture(me, oi, g, s.dict.has(PATCH));
            }
            Some("Form") if depth < MAX_FORM_DEPTH && self.scene.streams.len() < MAX_STREAMS => {
                let Some(data) = doc.stream_data(entry) else {
                    self.scene.has_unknown = true;
                    return;
                };
                let own = doc.look(&s.dict, b"Resources").and_then(|o| o.as_dict().ok()).cloned();
                let resources = own.unwrap_or_else(|| self.scene.streams[me].resources.clone());
                let mut g = g.clone();
                if let Some(Object::Array(m)) = doc.look(&s.dict, b"Matrix") {
                    let m: Vec<f64> = m.iter().filter_map(|o| num_of(Some(doc.deref(o)))).collect();
                    if let [a, b, c, d, e, f] = m[..] {
                        g.ctm = Affine::new(a, b, c, d, e, f).then(&g.ctm);
                    }
                }
                if let Some(Object::Array(b)) = doc.look(&s.dict, b"BBox") {
                    let b: Vec<f64> = b.iter().filter_map(|o| num_of(Some(doc.deref(o)))).collect();
                    if let [x0, y0, x1, y1] = b[..] {
                        let mut bounds = Bounds::EMPTY;
                        bounds.add(&quad_of(&g.ctm, x0, y0, x1, y1));
                        g.clip = g.clip.intersect(&bounds);
                    }
                }
                self.stream(data, resources, Some(OpRef { stream: me, op: oi }), id, g, depth + 1);
            }
            _ => self.scene.has_unknown = true,
        }
    }
}

/// The color an operator sets.
fn color_of(op: &Op, scale: Scale) -> Option<Rgb> {
    let n: Vec<f64> = op.args.iter().filter_map(Token::num).collect();
    match n[..] {
        [v] => Some(match scale {
            Scale::Light => [v as f32; 3],
            Scale::Ink => [1.0 - v as f32; 3],
        }),
        [r, g, b] => Some([r as f32, g as f32, b as f32]),
        [c, m, y, k] => Some(cmyk([c, m, y, k])),
        _ => None,
    }
}

fn cmyk([c, m, y, k]: [f64; 4]) -> Rgb {
    [c, m, y].map(|v| ((1.0 - v.min(1.0)) * (1.0 - k.min(1.0))) as f32)
}
