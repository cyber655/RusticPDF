//! Makes text of what a scan shows. A patch hides the old letters, and the same
//! text is written on top of it, in the most similar font of this computer.
//!
//! The patches only cover the ink, and are made of the paper around it. That way
//! shadows and grain go on, and lines, stamps and pictures stay. Everything is
//! measured in pixels of the scan, with y down.

use super::backdrop::{self, Backdrop, Piece};
use super::redact::{only_used, without};
use super::{
    Category, Content, NewResource, Replacement, StreamEdits, assemble, free_name, from_view, put, put_matrix, put_name,
    put_scanned_line, scan_mark, with_resources, write_page,
};
use crate::document::{Pdf, Resolve, num_of};
use crate::font::Style;
use crate::freefonts;
use crate::geom::{Affine, Point, quad_contains, quad_of};
use crate::ocr;
use crate::pdfium::{Engine, Image, StdWidths, View};
use crate::picture::NewPicture;
use crate::scene::{Bounds, Line, PATCH, Rgb, Run, Scene, Selection};
use crate::sysfont::{Outlined, SystemFonts};
use anyhow::{Context, Result, ensure};
use image::{DynamicImage, LumaA, Rgba};
use lopdf::{Object, ObjectId};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

/// Pixels per point if there is no picture that says it, and the limits.
const SHARPNESS: f64 = 200.0 / 72.0;
const SHARPNESS_RANGE: (f64, f64) = (100.0 / 72.0, 600.0 / 72.0);
const MAX_PIXELS: f64 = 24e6;
/// Paper does not need more, in percent.
const PATCH_QUALITY: u8 = 80;
/// Darker than this is ink: 0 is the paper, and 1 the letters.
const INK: f32 = 0.4;
/// Where the middle of a letter, dot or accent can be, in parts of the size above
/// the baseline. What is higher belongs to the line above.
const HEIGHT: (f64, f64) = (-0.25, 0.94);

/// Ink that is wider than some letters and covers more than this part of its area may be a
/// box. But letters that touch each other do so, too, above all if they are blurred.
const BOX: f64 = 0.62;
/// So much of the upper and the lower edge of a box is straight.
const STRAIGHT: f64 = 0.95;
/// A box with letters on it is higher than that, in parts of the size. Any other one has the
/// same color everywhere: this part of it is about as dark as most of it.
const LETTERS_ON_BOX: f64 = 0.85;
const EVEN: f64 = 0.88;
/// What is lower than that is a line, and no letters.
const LINE: f64 = 0.25;
/// A line that touches letters is at least that long without any of them, not thicker than this,
/// and hardly turned: so much up or down for each step along the text.
const RULE: f64 = 2.0;
const RULE_THICKNESS: f64 = 0.2;
const RULE_TURN: f64 = 0.05;
/// If letters go on that far behind the end of a line, only a part of a word was read.
const GOES_ON: f64 = 0.7;
/// Other text is next to a line if it is that close to one of its ends.
const BESIDE: f64 = 0.6;
/// If the letters start or end that far inside of where the line was read, some are missing. In a
/// short line, that counts sooner. They would stay in the picture next to the new text.
const MISSING: f64 = 0.8;
const MISSING_SHORT: f64 = 0.55;
/// If a word with so few letters is that much wider than they are, in parts of the size, one of
/// them was not read. Longer ones can be that much wider in another font.
const SHORT_WORD: usize = 4;
const WIDER: f64 = 0.35;
/// If they go that far beyond both ends, a pattern behind them was taken for letters.
const BEYOND: f64 = 0.6;
/// What is not wider than twice this is a stroke of a letter, in parts of the size.
const STROKE: f64 = 0.1;
/// Ink that covers so much of its area is as solid as the square of a legend.
const SOLID: f64 = 0.93;
/// How large a small picture between letters is, in parts of the size. What is smaller may
/// be a dot or a stroke.
const SMALL: f64 = 0.3;
const LARGE: f64 = 2.0;
/// Two colors of ink are the same if they are at least that similar, up to 1. Black and red
/// have 0.8, and blue and yellow 0.6.
const SAME_COLOR: f32 = 0.9;
/// If letters are that much wider than high, compared to a font, they are spaced out.
const SPACED: f64 = 1.3;
/// Lines longer than that show how they are tilted, in parts of the size.
const LONG: f64 = 4.0;
/// Unusual letters have to look that much better than normal ones, because noise
/// and blur can make a scan look like that, too.
const UNUSUAL: f64 = 1.5;
/// Lines that look more different from what was read stay a picture. Even the right
/// letters are quite different if this computer does not have the font. More is fine if there
/// is hardly a doubt about what was read.
const MAX_ERROR: f64 = 0.35;
const MAX_ERROR_SURE: f64 = 0.45;
/// The same for some letters. They fit better, unless they are wrong.
const MAX_ERROR_SHORT: f64 = 0.18;
const MAX_ERROR_SHORT_SURE: f64 = 0.28;
const SHORT: usize = 5;
/// Where the letters of a line are, from its baseline up in parts of the size. If it covers more
/// than a square of this size elsewhere, those were letters of another line.
const OWN_ROWS: Range<f64> = -0.45..1.15;
const COVERED: f64 = 0.15;
/// So many lines in the same font and size are no headings.
const SOME_LINES: usize = 4;
/// Lines that were read with less confidence stay a picture, too.
const SURE: f32 = 0.8;
const VERY_SURE: f32 = 0.96;
/// If the best font for a page is more different on average, it is written in none that is like
/// those on a computer: by hand or in blackletter. Printed books have up to 0.3.
const UNKNOWN_FONT: f64 = 0.31;
/// Serifs make at least that much of a difference, unless the letters are no usual ones at all.
const SERIFS_MATTER: f64 = 1.15;
/// So many "ſ" are on a page in blackletter.
const SOME_LONG_S: usize = 3;
/// A less common font has to fit that much better than Arial, Times or Courier.
const LESS_COMMON: f64 = 1.08;
const COMMON_FAMILIES: usize = 3;
/// If so many lines fit well to another common font, and that much better, a part of the page
/// has that one.
const SECOND: f64 = 0.72;
const SECOND_SIMILAR: f64 = 0.15;
const SECOND_LINES: usize = 3;
/// Another font than most of the page has is only right if it fits that much better.
const CLEARLY: f64 = 0.6;
/// Above this, a font is not the right one, just a similar one.
const SIMILAR: f64 = 0.1;
/// So many lines are compared to less common fonts, if they have at least that many letters.
const TRIED_LINES: usize = 8;
const TRIED_LETTERS: f64 = 12.0;
/// Letters with more rows of pixels are first compared at half the size.
const MANY_ROWS: usize = 32;
/// How different letters look is found out at this size at most, in pixels. Otherwise the same
/// text would look more different, the sharper a scan is.
const COMPARED_SIZE: f64 = 40.0;
/// Letters are blurred so many times to compare them, and more often if they are larger than
/// this. That way it is about the same part of a letter.
const BLURS: f64 = 6.0;
const BLURRED_SIZE: f64 = 28.0;
/// Some letters alone that are that small, compared to the rest of the page, are
/// rather other signs that were read as letters. Numbers of lines and footnotes are small.
const TINY: f64 = 0.6;
const TINY_NUMBER: f64 = 0.45;

const NORMAL: Style = Style { serif: false, mono: false, bold: false, italic: false };
const SERIF: Style = Style { serif: true, ..NORMAL };
const MONO: Style = Style { mono: true, ..NORMAL };
/// What most documents are written in: normal, bold and italic.
const FONTS: [(Style, [&str; 3]); 11] = [
    (NORMAL, ["ArialMT", "Arial-BoldMT", "Arial-ItalicMT"]),
    (SERIF, ["TimesNewRomanPSMT", "TimesNewRomanPS-BoldMT", "TimesNewRomanPS-ItalicMT"]),
    (MONO, ["CourierNewPSMT", "CourierNewPS-BoldMT", "CourierNewPS-ItalicMT"]),
    (NORMAL, ["Calibri", "Calibri-Bold", "Calibri-Italic"]),
    (SERIF, ["Cambria", "Cambria-Bold", "Cambria-Italic"]),
    (NORMAL, ["Verdana", "Verdana-Bold", "Verdana-Italic"]),
    (SERIF, ["Georgia", "Georgia-Bold", "Georgia-Italic"]),
    (NORMAL, ["Tahoma", "Tahoma-Bold", "Tahoma"]),
    (NORMAL, ["TrebuchetMS", "TrebuchetMS-Bold", "TrebuchetMS-Italic"]),
    (NORMAL, ["SegoeUI", "SegoeUI-Bold", "SegoeUI-Italic"]),
    (NORMAL, ["NotoSans-Regular", "NotoSans-Bold", "NotoSans-Italic"]),
];

/// A font that a scan may show, and that this computer has.
struct Face {
    id: fontdb::ID,
    name: String,
    style: Style,
    /// Its place in [`FONTS`], with those of [`freefonts::OTHERS`] behind them.
    family: usize,
}

impl Face {
    fn load(fonts: &mut SystemFonts) -> Vec<Face> {
        let mut out = vec![];
        for (family, (style, names)) in FONTS.into_iter().enumerate() {
            let stand_in = freefonts::STAND_INS.iter().find(|(name, _)| *name == names[0] && !fonts.has(name));
            match stand_in {
                Some((_, free)) => Face::add(&mut out, fonts, family, free.style, free.faces.iter().map(|(name, _)| *name)),
                None => Face::add(&mut out, fonts, family, style, names),
            }
        }
        out
    }

    /// Those that are less common.
    fn load_others(fonts: &mut SystemFonts) -> Vec<Face> {
        let mut out = vec![];
        for (i, free) in freefonts::OTHERS.iter().enumerate() {
            Face::add(&mut out, fonts, FONTS.len() + i, free.style, free.faces.iter().map(|(name, _)| *name));
        }
        out
    }

    /// Add the normal, bold and italic font of a family.
    fn add(out: &mut Vec<Face>, fonts: &mut SystemFonts, family: usize, style: Style, names: impl IntoIterator<Item = &'static str>) {
        let styles = [style, Style { bold: true, ..style }, Style { italic: true, ..style }];
        for (name, style) in names.into_iter().zip(styles) {
            // Another one takes the place of a font that is missing.
            let Some(id) = fonts.find(name, style, "").filter(|id| out.iter().all(|f| f.id != *id)) else { continue };
            let name = fonts.face(id).map_or(name.into(), |f| f.name.clone());
            out.push(Face { id, name, style, family });
        }
    }
}

/// A line of a scan as text that can be edited.
pub struct TracedLine {
    patch: NewPicture,
    /// Both to points of the page as displayed.
    patch_place: Affine,
    place: Affine,
    size: f64,
    /// Between the letters, on top of their own width.
    spacing: f64,
    color: Rgb,
    words: Vec<TracedWord>,
}

struct TracedWord {
    text: String,
    /// Where it starts, in points from the start of the line.
    start: f64,
    /// Its own, and that of a space behind it.
    width: f64,
    space: f64,
    font: String,
    style: Style,
}

impl TracedLine {
    /// How different it may look from the scan. `confidence` tells how sure it is what it says.
    /// It may be more if other lines look the same, see [`Look::is_usual`].
    fn max_error(&self, confidence: f32, is_usual: bool) -> f64 {
        let letters: usize = self.words.iter().map(|w| w.text.chars().count()).sum();
        match (letters > SHORT, confidence > VERY_SURE && is_usual) {
            (true, true) => MAX_ERROR_SURE,
            (true, false) => MAX_ERROR,
            (false, true) => MAX_ERROR_SHORT_SURE,
            (false, false) => MAX_ERROR_SHORT,
        }
    }

    /// Whether its patch covers letters of the line above or below, because they touch its own.
    /// They would be gone, unless that line becomes text as well.
    fn covers_others(&self, shown: &Shown) -> bool {
        let (Some(patch), Some(inverse)) = (self.patch.to_pixels(), self.place.invert()) else { return false };
        let (left, top) = (self.patch_place.e, self.patch_place.f - f64::from(patch.height()) / shown.scale);
        let is_foreign = |(x, y, new): &(u32, u32, &image::Rgba<u8>)| {
            let place = (left + (f64::from(*x) + 0.5) / shown.scale, top + (f64::from(*y) + 0.5) / shown.scale);
            let is_beside = !OWN_ROWS.contains(&(inverse.apply(place).1 / self.size));
            new[3] > 0 && is_beside && shown.pixel(place).is_some_and(|old| (0..3).any(|c| old[c].abs_diff(new[c]) > 80))
        };
        patch.enumerate_pixels().filter(is_foreign).count() as f64 > (COVERED * self.size * shown.scale).powi(2)
    }

    /// Put its patch on the picture of the page.
    pub(super) fn hide(&self, pixels: &mut [[u8; 3]], width: usize, height: usize, scale: f64) {
        let Some(patch) = self.patch.to_pixels() else { return };
        let left = (self.patch_place.e * scale).round() as usize;
        let top = (self.patch_place.f * scale).round() as usize - patch.height() as usize;
        for (x, y, color) in patch.enumerate_pixels().filter(|(.., p)| p[3] > 0) {
            let (x, y) = (left + x as usize, top + y as usize);
            if x < width && y < height {
                pixels[y * width + x] = [color[0], color[1], color[2]];
            }
        }
    }
}

/// The text of a page that was a picture.
#[derive(Default)]
pub struct TracedPage {
    pub lines: Vec<TracedLine>,
    /// What looks different from what was read. It can only be found.
    pub unsure: Vec<ocr::Line>,
    /// What stays of the scan if its background goes.
    pub rest: Option<Vec<Piece>>,
}

/// The page as a picture, or the part of it that starts at `left` and `top`.
pub struct Shown {
    pub(super) image: Image,
    left: usize,
    top: usize,
    /// Pixels per point.
    pub(super) scale: f64,
}

/// Make text of all lines that were read on a page. They get the same font and
/// size if they are about the same, as they would be in any document. With a
/// `backdrop`, that goes, if possible.
pub fn trace_page(shown: &Shown, read: Vec<ocr::Line>, backdrop: Option<Backdrop>, fonts: &mut SystemFonts) -> TracedPage {
    let mut faces = Face::load(fonts);
    let mut lines: Vec<Option<Rough>> = read.iter().map(Rough::of_read).collect();
    for i in 0..lines.len() {
        let touches = lines[i].as_ref().map(|l| l.touches(lines.iter().flatten()));
        lines[i].iter_mut().zip(touches).for_each(|(l, touches)| l.touches = touches);
    }
    let tilt = tilt_of(lines.iter().flatten());
    let measure = |fonts: &SystemFonts, faces: &[Face]| -> Vec<Option<Measured>> {
        lines.iter().map(|l| Measured::new(shown, l.as_ref()?, tilt, fonts, faces).ok()).collect()
    };
    let mut measured = measure(fonts, &faces);
    let others = other_faces(&measured, fonts, &faces);
    if !others.is_empty() {
        faces.extend(others);
        measured = measure(fonts, &faces);
    }
    let long_s = read.iter().flat_map(|l| &l.words).map(|w| w.text.matches('ſ').count()).sum::<usize>();
    let unknown = error_of_unknown(&measured, &faces, long_s >= SOME_LONG_S);
    let looks = agree(&measured, &faces, shown.scale, None);
    let mut out = TracedPage::default();
    for ((read, line), look) in read.into_iter().zip(measured).zip(looks) {
        let is_usual = look.is_some_and(|l| l.is_usual);
        let traced = line.zip(look).and_then(|(line, look)| line.traced(shown, look, fonts, &faces));
        match traced {
            // Some lines in another font among pictures of the others would only look odd.
            Some((line, error)) if read.confidence > SURE && error < unknown.unwrap_or(line.max_error(read.confidence, is_usual)) && !line.covers_others(shown) && !is_filled_in(&read) => {
                out.lines.push(line);
            }
            _ => out.unsure.push(read),
        }
    }
    use_normal_spaces(&mut out.lines);
    out.rest = backdrop.and_then(|b| backdrop::pieces(shown, &out.lines, b));
    out
}

/// Unless a page has justified text, the spaces between words are those of the font.
/// They were only measured roughly.
fn use_normal_spaces(lines: &mut [TracedLine]) {
    let gaps = |l: &TracedLine| -> Vec<f64> {
        l.words.windows(2).map(|w| (w[1].start - w[0].start - w[0].width) / w[0].space).collect()
    };
    let is_plain = |l: &&TracedLine| l.spacing == 0.0 && l.words.len() > 3;
    let of_line = |gaps: Vec<f64>| (middle_of(gaps.iter().map(|g| (*g, 1.0)).collect()), gaps.len() as f64);
    let of_lines: Vec<(f64, f64)> = lines.iter().filter(is_plain).map(gaps).map(of_line).collect();
    // Justified lines all have others.
    let usual = middle_of(of_lines.clone());
    let spread = middle_of(of_lines.into_iter().map(|(gap, count)| ((gap - usual).abs(), count)).collect());
    let is_ragged = (0.7..1.4).contains(&usual) && spread < 0.08;
    for line in lines.iter_mut().filter(|l| is_ragged && l.spacing == 0.0) {
        let gaps = gaps(line);
        for (i, gap) in gaps.into_iter().enumerate() {
            // Columns of a table stay where they are.
            if (0.5..1.5).contains(&gap) {
                line.words[i + 1].start = line.words[i].start + line.words[i].width + line.words[i].space;
            }
        }
    }
}

/// Make text of a single recognized line, see [`Scene::scanned_lines`], however
/// different it looks. Nothing is on the page yet.
pub fn trace_line(pdf: &mut Pdf, scene: &Scene, line: usize, engine: &Engine) -> Result<TracedLine> {
    let mut own = Rough::of_line(scene, &scene.scanned_lines[line]);
    ensure!(!own.words.is_empty(), "There is no text here");
    let middle = scene.scanned_lines[line].quad();
    let scale = sharpness(pdf, scene, Some(crate::geom::quad_center(&middle)));
    let rough = |lines: &[Line]| lines.iter().map(|l| Rough::of_line(scene, l)).collect::<Vec<_>>();
    let (scanned, real) = (rough(&scene.scanned_lines), rough(&scene.lines));
    // Long lines of the scan may all have become real text by now.
    let tilt = tilt_of(scanned.iter().filter(|l| l.is_long())).or_else(|| tilt_of(scanned.iter().chain(&real)));
    own.touches = own.touches(scanned.iter().chain(&real));
    let area = own.around(scale);
    let (page_w, page_h) = scene.page_box.size();
    let (left, top) = (area.x0.floor().max(0.0), area.y0.floor().max(0.0));
    let (right, bottom) = (area.x1.min(page_w * scale).ceil(), area.y1.min(page_h * scale).ceil());
    ensure!(right - left >= 4.0 && bottom - top >= 4.0, "This text is not on the page");
    ensure!((right - left) * (bottom - top) <= MAX_PIXELS, "This text is too large to be edited");
    let view = View {
        page_px: [(page_w * scale) as f32, (page_h * scale) as f32],
        origin: [left as f32, top as f32],
        size: [(right - left) as u32, (bottom - top) as u32],
    };
    let bytes = page_without_text(pdf, scene)?;
    let image = engine.run(move |p| p.render(&bytes, 0, view))?;
    let shown = Shown { image, left: left as usize, top: top as usize, scale };
    let mut faces = Face::load(&mut pdf.fonts);
    // It was too unclear to be sure. Then it rather has the font of the text around it.
    let usual = usual_font(pdf, scene);
    if usual.is_some_and(|id| faces.iter().all(|f| f.id != id)) {
        let others = Face::load_others(&mut pdf.fonts);
        let family = others.iter().find(|f| Some(f.id) == usual).map(|f| f.family);
        faces.extend(others.into_iter().filter(|f| Some(f.family) == family));
    }
    let mut measured = [Some(Measured::new(&shown, &own, tilt, &pdf.fonts, &faces)?)];
    let others = other_faces(&measured, &mut pdf.fonts, &faces);
    if !others.is_empty() {
        faces.extend(others);
        measured = [Some(Measured::new(&shown, &own, tilt, &pdf.fonts, &faces)?)];
    }
    let usual = usual.and_then(|id| faces.iter().position(|f| f.id == id));
    let look = agree(&measured, &faces, scale, usual).pop().flatten();
    let [measured] = measured;
    let traced = measured.zip(look).and_then(|(line, look)| line.traced(&shown, look, &pdf.fonts, &faces));
    Ok(traced.context("No suitable font was found on this computer")?.0)
}

impl Shown {
    /// Draw a page for [`trace_page`]. `page` is a file with nothing but it, and
    /// `sharpness` that of the scan in pixels per point.
    pub fn page(page: Vec<u8>, (width, height): (f64, f64), sharpness: f64, engine: &Engine) -> Result<Shown> {
        let scale = sharpness.min((MAX_PIXELS / (width * height)).sqrt());
        let size = [width, height].map(|v| ((v * scale).round() as u32).max(1));
        let view = View { page_px: [(width * scale) as f32, (height * scale) as f32], origin: [0.0; 2], size };
        let image = engine.run(move |p| p.render(&page, 0, view))?;
        Ok(Shown { image, left: 0, top: 0, scale })
    }

    /// What is at a point of the page.
    fn pixel(&self, (x, y): Point) -> Option<[u8; 4]> {
        let [columns, rows] = self.image.size.map(|v| v as usize);
        let place = |v: f64, start: usize, count: usize| ((v * self.scale) as usize).checked_sub(start).filter(|v| *v < count);
        let (x, y) = (place(x, self.left, columns)?, place(y, self.top, rows)?);
        self.image.rgba.as_chunks::<4>().0.get(y * columns + x).copied()
    }
}

/// A file with nothing but this page as the scan shows it: without marks, and without
/// the text that is real already. That would only be read once more.
pub fn page_without_text(pdf: &Pdf, scene: &Scene) -> Result<Vec<u8>> {
    if scene.lines.is_empty() {
        return Ok(pdf.page_without_marks(scene.page));
    }
    let mut edits = StreamEdits::new();
    for run in scene.lines.iter().flat_map(|l| &l.runs).map(|r| &scene.runs[*r]) {
        let bytes = without(scene, run, &vec![true; run.items.len()]);
        edits.entry(run.stream).or_default().ops.push(Replacement { op: run.op, bytes });
    }
    let mut copy = pdf.page_alone(scene.page)?;
    let (data, resources) = assemble(&mut copy, scene, edits, Content::Whole)?;
    write_page(&mut copy, scene, data, resources)?;
    Ok(copy.page_without_marks(scene.page))
}

/// Pixels per point of the scan at some place of the page, or of the sharpest one.
pub fn sharpness(pdf: &Pdf, scene: &Scene, at: Option<Point>) -> f64 {
    let (page_w, page_h) = scene.page_box.size();
    let of_picture = |(i, p): (usize, &crate::scene::Picture)| {
        let ctx = &scene.streams[p.stream];
        let picture = pdf.doc.resource(&ctx.resources, b"XObject", ctx.ops[p.op].name_arg()?).and_then(|o| pdf.doc.dict(o))?;
        let width = num_of(pdf.doc.look(picture, b"Width"))?;
        let is_meant = match at {
            Some(at) => quad_contains(&scene.quad(&Selection::Picture(i)), at, 0.0),
            // Not a small logo on it.
            None => p.matrix.det().abs() > 0.1 * page_w * page_h,
        };
        (is_meant && !p.is_patch).then(|| width / p.matrix.a.hypot(p.matrix.b))
    };
    let sharpest = scene.pictures.iter().enumerate().filter_map(of_picture).filter(|s| s.is_finite()).reduce(f64::max);
    sharpest.unwrap_or(SHARPNESS).clamp(SHARPNESS_RANGE.0, SHARPNESS_RANGE.1)
}

// ---- writing it ----------------------------------------------------------

/// Put a line on the page, as the last text of it, in place of the invisible one.
pub fn put_traced(pdf: &mut Pdf, scene: &Scene, replaced: usize, line: &TracedLine) -> Result<()> {
    let fonts = embed_fonts(pdf, [line])?;
    let gone = scene.scanned_lines[replaced].runs.iter().map(|r| &scene.scanned[*r]);
    write_lines(pdf, scene, gone, std::slice::from_ref(line), None, &fonts, None)
}

/// Put what was recognized on some pages in place of the invisible text there.
pub fn add_traced(pdf: &mut Pdf, std: &StdWidths, pages: &[(ObjectId, TracedPage)]) -> Result<()> {
    let fonts = embed_fonts(pdf, pages.iter().flat_map(|(_, p)| &p.lines))?;
    let unsure = super::font_for_scans(pdf, pages.iter().flat_map(|(_, p)| &p.unsure))?;
    for (page, traced) in pages {
        let scene = Scene::build(pdf, *page, std);
        let hidden = unsure.map(|font| (font, &traced.unsure[..]));
        write_lines(pdf, &scene, &scene.scanned, &traced.lines, traced.rest.as_deref(), &fonts, hidden)?;
    }
    Ok(())
}

type Fonts = HashMap<(String, Style), (fontdb::ID, ObjectId)>;

/// The fonts of all lines. Each is embedded only once, so it has to know all
/// letters by then.
fn embed_fonts<'a>(pdf: &mut Pdf, lines: impl IntoIterator<Item = &'a TracedLine>) -> Result<Fonts> {
    let mut letters: HashMap<(&str, Style), BTreeSet<char>> = HashMap::new();
    for word in lines.into_iter().flat_map(|l| &l.words) {
        letters.entry((&word.font, word.style)).or_insert_with(|| BTreeSet::from([' '])).extend(word.text.chars());
    }
    let mut out = Fonts::new();
    for ((name, style), letters) in letters {
        let text: String = letters.into_iter().collect();
        let face = pdf.fonts.find(name, style, &text).context("No suitable font was found on this computer")?;
        text.chars().for_each(|c| {
            pdf.fonts.use_char(face, c);
        });
        let font = pdf.embed_font(face).context("The font could not be embedded")?;
        out.insert((name.to_string(), style), (face, font));
    }
    Ok(out)
}

/// `gone` is the invisible text that is replaced, and `hidden` what is only added
/// as such, with its font. If there is a `rest`, it takes the place of the scan.
fn write_lines<'a>(
    pdf: &mut Pdf,
    scene: &Scene,
    gone: impl IntoIterator<Item = &'a Run>,
    lines: &[TracedLine],
    rest: Option<&[Piece]>,
    fonts: &Fonts,
    hidden: Option<((fontdb::ID, ObjectId), &[ocr::Line])>,
) -> Result<()> {
    let mut edits = StreamEdits::from([(0, super::StreamEdit::default())]);
    for run in gone {
        let bytes = without(scene, run, &vec![true; run.items.len()]);
        edits.entry(run.stream).or_default().ops.push(Replacement { op: run.op, bytes });
    }
    if let Some(rest) = rest {
        backdrop::replace(pdf, scene, rest, &mut edits)?;
    }
    let (mut data, resources) = assemble(pdf, scene, edits, Content::Whole)?;
    let to_page = from_view(scene)?;
    let mut added: Vec<NewResource> = vec![];

    // All of the patches come first. One must not hide a new letter of the line above.
    // Without the scan, there is nothing to hide.
    let hiding = if rest.is_none() { lines } else { &[] };
    for (i, line) in hiding.iter().enumerate() {
        let object = line.patch.clone().store(pdf);
        if let Some(Object::Stream(patch)) = pdf.doc.objects.get(&object) {
            let mut patch = patch.clone();
            patch.dict.set(PATCH, true);
            pdf.set(object, patch);
        }
        let name = free_name(pdf, &resources, Category::XObject, "EdI", object, i);
        data.extend_from_slice(b"q\n");
        put_matrix(&mut data, &line.patch_place.then(&to_page), "cm");
        put_name(&mut data, &name);
        data.extend_from_slice(b"Do\nQ\n");
        added.push(NewResource { category: Category::XObject, name, object });
    }
    let mut names: HashMap<ObjectId, Vec<u8>> = HashMap::new();
    let mut name_of = |pdf: &Pdf, object: ObjectId, added: &mut Vec<NewResource>| {
        let count = names.len();
        let new = || {
            let name = free_name(pdf, &resources, Category::Font, "EdF", object, count);
            added.push(NewResource { category: Category::Font, name: name.clone(), object });
            name
        };
        names.entry(object).or_insert_with(new).clone()
    };
    let used = scene.runs.iter().chain(&scene.scanned).filter_map(|r| r.scan_line).max().unwrap_or(0);
    let mut numbers = used + 1..;
    for (line, number) in lines.iter().zip(&mut numbers) {
        let of_word = |w: &TracedWord| {
            let (face, font) = fonts[&(w.font.clone(), w.style)];
            (face, name_of(pdf, font, &mut added))
        };
        let of_words: Vec<(fontdb::ID, Vec<u8>)> = line.words.iter().map(of_word).collect();
        put_line(&mut data, pdf, line, number, &of_words, &to_page);
    }
    if let Some(((face, font), lines)) = hidden.filter(|(_, lines)| !lines.is_empty()) {
        let name = name_of(pdf, font, &mut added);
        data.extend_from_slice(b"q\nBT\n");
        put_name(&mut data, &name);
        put(&mut data, &[1.0], "Tf");
        put(&mut data, &[3.0], "Tr");
        for (line, number) in lines.iter().zip(numbers) {
            put_scanned_line(&mut data, pdf, face, line, number, &to_page);
        }
        data.extend_from_slice(b"ET\nQ\n");
    }
    let mut resources = with_resources(pdf, &resources, &added);
    if rest.is_some() {
        // Or the scan would still be in the file.
        resources = only_used(pdf, &data, &resources);
    }
    write_page(pdf, scene, data, resources)
}

/// `fonts` are those of the words, with their names on the page. `number` is that of the
/// line, see [`crate::scene::SCAN_MARK`].
fn put_line(out: &mut Vec<u8>, pdf: &mut Pdf, line: &TracedLine, number: u32, fonts: &[(fontdb::ID, Vec<u8>)], to_page: &Affine) {
    out.extend_from_slice(b"q\nBT\n");
    if line.spacing != 0.0 {
        put(out, &[line.spacing], "Tc");
    }
    put(out, &line.color.map(f64::from), "rg");
    put_matrix(out, &line.place.then(to_page), "Tm");
    let mut x = 0.0;
    let mut words = line.words.iter().zip(fonts).peekable();
    let mut last = None;
    while let Some((word, font)) = words.next() {
        if last != Some(font) {
            put_name(out, &font.1);
            put(out, &[line.size], "Tf");
            put_name(out, &scan_mark(number));
            out.extend_from_slice(b"MP\n[");
        }
        last = Some(font);
        // Each word starts where it does in the scan.
        let mut shown = format!("{:.1} <", (x - word.start) / line.size * 1000.0);
        x = word.start;
        let space = if words.peek().is_some() { " " } else { "" };
        for (glyph, width) in word.text.chars().chain(space.chars()).filter_map(|c| pdf.fonts.use_char(font.0, c)) {
            shown.push_str(&format!("{glyph:04X}"));
            x += width / 1000.0 * line.size + line.spacing;
        }
        out.extend_from_slice(shown.as_bytes());
        out.extend_from_slice(if words.peek().is_some_and(|(_, f)| *f == font) { b"> " } else { b">] TJ\n" });
    }
    out.extend_from_slice(b"ET\nQ\n");
}

// ---- measuring -----------------------------------------------------------

/// What a line says, and about where it is.
struct Rough {
    words: Vec<String>,
    /// From the start of the baseline, with y up, to points of the page as displayed.
    frame: Affine,
    length: f64,
    size: f64,
    /// Whether other text is that close to its start and its end that its letters could be
    /// taken for some of this line, as in narrow columns of a table.
    touches: [bool; 2],
}

/// Whether a word is only a sign like "■" or "☐", but no bullet. That is what a small
/// picture is read as, whatever it shows, so it stays one. The sides of a box to tick are
/// read as "[" or "|", and what is in it would be lost.
fn is_sign(word: &str) -> bool {
    word.chars().all(|c| ('\u{2580}'..='\u{27bf}').contains(&c) && !"▪◦●○".contains(c) || "[]|".contains(c))
}

/// Whether a line to write on is in it. What is written there is often not read.
fn is_filled_in(line: &ocr::Line) -> bool {
    line.words.iter().any(|w| w.text.starts_with('_') || w.text.ends_with('_'))
}

impl Rough {
    fn of_read(line: &ocr::Line) -> Option<Rough> {
        let is_text = |w: &&ocr::Word| !is_sign(&w.text);
        let words: Vec<ocr::Word> = line.words.iter().filter(is_text).cloned().collect();
        let line = ocr::Line { words, ..*line };
        let (frame, length, size) = super::place_of(&line)?;
        Some(Rough { words: line.words.into_iter().map(|w| w.text).collect(), frame, length, size, touches: [false; 2] })
    }

    fn of_line(scene: &Scene, l: &Line) -> Rough {
        let (x0, x1) = l.extent(&(0..l.units.len()));
        let text: String = l.units.iter().map(|u| &u.text[..]).collect();
        let frame = Affine::translate(x0, 0.0).then(&l.frame).then(&scene.page_box.to_view());
        Rough { words: text.split_whitespace().filter(|w| !is_sign(w)).map(str::to_string).collect(), frame, length: x1 - x0, size: l.size, touches: [false; 2] }
    }

    fn is_long(&self) -> bool {
        self.length > LONG * self.size
    }

    /// See [`Rough::touches`]. The line itself may be among the others.
    fn touches<'a>(&self, others: impl Iterator<Item = &'a Rough>) -> [bool; 2] {
        let Some(inverse) = self.frame.invert() else { return [false; 2] };
        let is_near = |(x, y): Point, end: f64| (x - end).abs() < BESIDE * self.size && y.abs() < 0.5 * self.size;
        others.fold([false; 2], |[start, end], o| {
            let [from, to] = [0.0, o.length].map(|x| inverse.apply(o.frame.apply((x, 0.0))));
            let middle = (from.0 + to.0) / 2.0;
            [start || middle < 0.0 && is_near(to, 0.0), end || middle > self.length && is_near(from, self.length)]
        })
    }

    /// What has to be looked at, in pixels of the page.
    fn around(&self, scale: f64) -> Bounds {
        let to_pixels = self.frame.then(&Affine::scale(scale, scale));
        bounds_of(&quad_of(&to_pixels, -self.size, -self.size, self.length + self.size, 1.8 * self.size))
    }

    /// Turned to a direction, if it is almost that.
    fn turned_to(&self, degrees: f64) -> Affine {
        let turn = between(self.frame.angle_deg(), degrees);
        if turn.abs() > 10.0 {
            return self.frame;
        }
        self.frame.then(&Affine::rotate_deg(turn).around(self.frame.apply((self.length / 2.0, 0.3 * self.size))))
    }
}

/// How far to turn from one angle to another.
fn between(from: f64, to: f64) -> f64 {
    (to - from + 180.0).rem_euclid(360.0) - 180.0
}

/// The direction of the longest line. A few letters do not show it well enough.
fn tilt_of<'a>(lines: impl IntoIterator<Item = &'a Rough>) -> Option<f64> {
    lines.into_iter().max_by(|a, b| a.length.total_cmp(&b.length)).map(|l| l.frame.angle_deg())
}

/// Everything that has to be known about a line to write it.
struct Measured {
    words: Vec<String>,
    letters: Raster,
    /// From there to pixels of the page.
    frame: Affine,
    is_long: bool,
    /// Its rough size in pixels, and how much stronger its ink could be.
    size: f64,
    reserve: f64,
    /// How it would look in each of the fonts.
    fits: Vec<Option<Look>>,
    patch: NewPicture,
    patch_place: Affine,
    color: Rgb,
    paper: f32,
}

/// How to write a line.
#[derive(Clone, Copy)]
struct Look {
    face: usize,
    /// In pixels.
    size: f64,
    /// The same if only the height of the letters counts.
    size_by_height: f64,
    /// Whether its letters have more space between them than usual.
    is_spaced: bool,
    /// How different it is, with the doubt about unusual fonts.
    error: f64,
    /// See [`Fit::shape`].
    shape: f64,
    /// See [`Fit::ink`].
    ink: f32,
    /// Whether several lines look like that. Then it is hardly a heading in another font.
    is_usual: bool,
    /// Size, direction and color of the lines around it, if it is almost like them.
    usual_size: Option<f64>,
    angle: Option<f64>,
    color: Option<Rgb>,
}

impl Look {
    /// In the font with the number `face`. `size` is about the size.
    fn of(fonts: &SystemFonts, faces: &[Face], face: usize, shown: &Raster, words: &[String], size: f64, reserve: f64) -> Option<Look> {
        let fit = Fit::of_line(fonts, faces, face, shown, words, size)?;
        let error = fit.error * doubt(faces[face].style, f64::from(strength(fit.ink)), reserve);
        let (size, size_by_height, is_spaced) = (fit.size, fit.size_by_height, fit.spacing != 0.0);
        Some(Look { face, size, size_by_height, is_spaced, error, shape: fit.shape, ink: fit.ink, is_usual: false, usual_size: None, angle: None, color: None })
    }
}

impl Measured {
    fn new(shown: &Shown, line: &Rough, tilt: Option<f64>, fonts: &SystemFonts, faces: &[Face]) -> Result<Measured> {
        let scale = shown.scale;
        let (mut strip, left, top) = Strip::cut(shown, &line.around(scale), line.size * scale).context("This text is not on the page")?;
        let direction = tilt.filter(|_| !line.is_long()).map_or(line.frame, |tilt| line.turned_to(tilt));
        let frame = Affine::scale(1.0 / scale, 1.0 / scale).then(&direction).then(&Affine::scale(scale, scale));
        let frame = frame.then(&Affine::translate(-(left as f64), -(top as f64)));
        let (length, size) = (line.length * scale, line.size * scale);
        for (_, end) in line.touches.iter().zip([0.0, length]).filter(|(touches, _)| **touches) {
            strip.end_at_gap(&frame, end, length, size);
        }
        // The size and place are only known well enough after a first look. Without
        // them, letters of the line above would be taken for a part of this one.
        let look = |strip: &mut Strip| -> Result<(Letters, Option<Fit>)> {
            let letters = Letters::find(strip, &frame, (0.0, length), size)?;
            let shape = letters.straight(strip);
            let fits = for_each(faces, |f| Fit::of_line(fonts, faces, f, &shape, &line.words, size));
            Ok((letters, fits.into_iter().flatten().min_by(|a, b| a.error.total_cmp(&b.error))))
        };
        let (mut rough, mut fit) = look(&mut strip)?;
        // Small pictures between the letters stay if the text fits clearly better without them.
        if !rough.odd.is_empty() {
            let before = strip.beyond.clone();
            strip.leave_out(&rough.odd);
            let error = fit.as_ref().map_or(1.0, |f| f.error);
            match look(&mut strip) {
                Ok((letters, Some(better))) if better.error < CLEARLY * error => (rough, fit) = (letters, Some(better)),
                _ => strip.beyond = before,
            }
        }
        ensure!(rough.goes_on < GOES_ON * size, "Only a part of this word could be read");
        let fit = fit.context("No suitable font was found on this computer")?;
        let frame = Affine::translate(0.0, fit.baseline).then(&rough.frame);
        let letters = Letters::find(&mut strip, &frame, (rough.extent.x0, rough.extent.x1), fit.size.min(size))?;
        let (front, behind) = (letters.extent.x0 / size, (length - letters.extent.x1) / size);
        let missing = if line.is_long() { MISSING } else { MISSING_SHORT };
        ensure!(front.max(behind) < missing, "Only a part of this word could be read");
        ensure!(front.max(behind) > -BEYOND, "The letters cannot be told apart from what is behind them");
        let shape = letters.straight(&strip);
        let reserve = letters.reserve(&strip);
        let fits = for_each(faces, |i| Look::of(fonts, faces, i, &shape, &line.words, fit.size, reserve));
        // Some letters may have been taken for a part of the box, or the other way around.
        let is_certain = !rough.has_box && !letters.has_box || fits.iter().flatten().any(|l| l.error < MAX_ERROR);
        ensure!(is_certain, "The letters cannot be told apart from what is behind them");
        let to_page = Affine::translate(left as f64, top as f64);
        let (patch, patch_place) = letters.patch(&strip);
        let (color, paper) = letters.color(&strip);
        Ok(Measured {
            words: line.words.clone(),
            letters: shape,
            frame: letters.frame.then(&to_page),
            is_long: line.is_long(),
            size: fit.size,
            reserve,
            fits,
            patch,
            patch_place: patch_place.then(&to_page),
            color,
            paper,
        })
    }

    fn weight(&self) -> f64 {
        self.words.iter().map(|w| w.chars().count()).sum::<usize>() as f64
    }

    fn angle(&self) -> f64 {
        self.frame.angle_deg()
    }

    /// The words with their fonts: some may be bold or italic, unlike the others.
    fn styles(&self, look: Look, fonts: &SystemFonts, faces: &[Face]) -> Vec<(usize, String)> {
        let all = |face: usize| self.words.iter().map(move |w| (face, w.clone())).collect::<Vec<_>>();
        let usual = all(look.face);
        let size = look.usual_size.unwrap_or(look.size);
        let of_line = |words: &[(usize, String)]| Fit::of(fonts, &self.letters, &self.letters.pieces(), words, faces, size, None);
        let Some(line) = of_line(&usual) else { return usual };
        if look.is_spaced || line.places.len() < 2 {
            return usual;
        }
        let error = |i: usize, face: usize| {
            let (from, to) = line.places[i];
            let own = self.letters.part(from, to);
            let fit = Fit::of(fonts, &own, &[(from, to)], &[(face, self.words[i].clone())], faces, size, Some(size));
            fit.map_or(1.0, |f| f.error)
        };
        let is_long = |i: &usize| self.words[*i].chars().count() > 2;
        let errors: Vec<(usize, f64)> = (0..self.words.len()).filter(is_long).map(|i| (i, error(i, look.face))).collect();
        // Nothing can be said if this is not the right font anyway.
        if errors.is_empty() || middle_of(errors.iter().map(|(_, e)| (*e, 1.0)).collect()) > SIMILAR {
            return usual;
        }
        let siblings: Vec<usize> = (0..faces.len()).filter(|f| *f != look.face && faces[*f].family == faces[look.face].family).collect();
        let mut out = usual.clone();
        for (i, usual) in errors {
            let of_siblings = siblings.iter().map(|f| (*f, error(i, *f)));
            let Some((face, best)) = of_siblings.min_by(|a, b| a.1.total_cmp(&b.1)) else { continue };
            if best.max(0.03) < CLEARLY * usual {
                out[i].0 = face;
            }
        }
        // Short words between two that look the same.
        for i in 1..out.len() - 1 {
            if !is_long(&i) && out[i - 1].0 == out[i + 1].0 {
                out[i].0 = out[i - 1].0;
            }
        }
        // A word that was misread can look more like another font. The line does not then.
        let is_better = out != usual && of_line(&out).is_some_and(|f| f.error < line.error);
        if is_better { out } else { usual }
    }

    /// The line in its final look, and how different that is.
    fn traced(self, shown: &Shown, look: Look, fonts: &SystemFonts, faces: &[Face]) -> Option<(TracedLine, f64)> {
        let words = self.styles(look, fonts, faces);
        let fit = |size| Fit::best(fonts, &self.letters, &words, faces, look.size, size);
        let fit = look.usual_size.and_then(|size| fit(Some(size))).or_else(|| fit(None))?;
        let scale = shown.scale;
        let to_points = Affine::scale(1.0 / scale, 1.0 / scale);
        let start = fit.starts[0];
        let middle = (self.letters.x0 + self.letters.width as f64 / 2.0, fit.baseline);
        let turn = look.angle.map_or(0.0, |to| between(self.angle(), to));
        let frame = self.frame.then(&Affine::rotate_deg(turn).around(self.frame.apply(middle)));
        let traced = |(((face, text), x), width): (((usize, String), f64), f64)| {
            let Face { id, name, style, .. } = &faces[face];
            let space = fonts.outline(*id, " ").map_or(0.25, |o| o.width) * fit.size;
            TracedWord { text, start: (x - start) / scale, width: width / scale, space: space / scale, font: name.clone(), style: *style }
        };
        let line = TracedLine {
            patch: self.patch,
            patch_place: self.patch_place.then(&to_points),
            place: Affine::new(scale, 0.0, 0.0, scale, start, fit.baseline).then(&frame).then(&to_points),
            size: fit.size / scale,
            spacing: fit.spacing / scale,
            color: look.color.unwrap_or_else(|| with_strength(self.color, self.paper, strength(look.ink))),
            words: fit.words.into_iter().zip(fit.starts).zip(fit.widths).map(traced).collect(),
        };
        // What was not read, such as "$" or "½", would be lost with the picture of it.
        Some((line, if fit.lacks_letters { 1.0 } else { fit.error }))
    }
}

/// Less common fonts that are the right ones for some lines. With all of them, a page would
/// take several times as long. And if none is right, any of them can be the most similar one,
/// however odd it looks. Then a common one is better.
fn other_faces(lines: &[Option<Measured>], fonts: &mut SystemFonts, faces: &[Face]) -> Vec<Face> {
    let error = |l: &Measured| l.fits.iter().flatten().map(|l| l.error).fold(1.0, f64::min);
    let is_unclear = |l: &&Measured| l.weight() >= TRIED_LETTERS && error(l) > SIMILAR / 2.0;
    let mut tried: Vec<&Measured> = lines.iter().flatten().filter(is_unclear).collect();
    if tried.is_empty() {
        return vec![];
    }
    tried.sort_by(|a, b| b.weight().total_cmp(&a.weight()));
    tried.truncate(TRIED_LINES);
    let mut others = Face::load_others(fonts);
    others.retain(|f| faces.iter().all(|known| known.family != f.family && known.id != f.id));
    let mut right: HashMap<usize, usize> = HashMap::new();
    let needed = tried.len().min(2);
    for line in tried {
        // Hardly any text is only italic.
        let of = |i: usize| Look::of(fonts, &others, i, &line.letters, &line.words, line.size, line.reserve);
        let looks = for_each(&others, |i| (!others[i].style.italic).then(|| of(i)).flatten());
        let best = looks.into_iter().flatten().min_by(|a, b| a.error.total_cmp(&b.error));
        if let Some(look) = best.filter(|l| l.error < SIMILAR && l.error.max(0.03) < CLEARLY * error(line)) {
            *right.entry(others[look.face].family).or_default() += 1;
        }
    }
    others.retain(|f| right.get(&f.family).is_some_and(|lines| *lines >= needed));
    others
}

/// The font most of the real text of a page has.
fn usual_font(pdf: &mut Pdf, scene: &Scene) -> Option<fontdb::ID> {
    let mut letters: HashMap<usize, usize> = HashMap::new();
    for run in scene.lines.iter().flat_map(|l| &l.runs).map(|r| &scene.runs[*r]) {
        *letters.entry(run.font).or_default() += run.items.len();
    }
    let (font, _) = letters.into_iter().max_by_key(|(font, count)| (*count, *font))?;
    pdf.fonts.find(&scene.fonts[font].name, scene.fonts[font].style, "")
}

/// How the lines of a page look in the font that most of them have.
struct Typical {
    ink: f64,
    size: f64,
    error: f64,
}

impl Typical {
    /// Whether a line is not bold, though most others are. Ink never gets less on paper, so
    /// this can also be said of a line alone.
    fn is_too_thin(&self, bold: &Look, normal: &Look) -> bool {
        let wanted = f64::from(bold.ink / normal.ink);
        let is_thinner = |part: f64| f64::from(bold.ink) / self.ink.max(1.0) < 1.0 - part * (1.0 - wanted).max(0.2);
        // The ink of small letters spreads so much that only their shape tells it.
        let may_be = bold.size < 0.85 * self.size || is_thinner(0.3);
        is_thinner(0.6) || may_be && normal.error.max(0.03) < CLEARLY * bold.error
    }

    /// Whether a line is bold, though most others are not. If it is not `long`, only a font that
    /// is the right one tells.
    fn is_too_thick(&self, normal: &Look, bold: &Look, is_long: bool) -> bool {
        let wanted = f64::from(normal.ink / bold.ink);
        let is_thicker = |part: f64| f64::from(normal.ink) / self.ink > 1.0 + part * (wanted - 1.0).max(0.2);
        if self.error < SIMILAR && bold.error < SIMILAR.min(normal.error) && is_thicker(0.3) {
            return true;
        }
        if !is_long {
            return false;
        }
        // If the page really has this font, bold letters also have the shape of the bold one.
        let has_shape = self.error > SIMILAR || bold.error < 1.5 * normal.error;
        normal.error > SIMILAR / 2.0 && normal.size > 0.85 * self.size && is_thicker(0.6) && has_shape
    }
}

/// How much a line says about which font a page has, with those of all fonts. A line that no
/// font fits to says nothing.
fn votes_of(lines: &[&Measured]) -> Vec<f64> {
    let best = |l: &Measured| l.fits.iter().flatten().map(|f| f.error).fold(0.5, f64::min);
    lines.iter().map(|l| l.weight() * (1.0 - 4.0 * best(l)).max(0.01)).collect()
}

/// How different lines look in some fonts on average, if each has the best one of them.
fn mean_error(lines: &[&Measured], votes: &[f64], faces: &[usize], of: fn(&Look) -> f64) -> f64 {
    let best = |l: &Measured| faces.iter().filter_map(|f| l.fits[*f].as_ref()).map(of).fold(0.5, f64::min);
    lines.iter().zip(votes).map(|(l, votes)| votes * best(l)).sum::<f64>() / votes.iter().sum::<f64>()
}

/// The normal and the bold font of each family, as numbers of `faces`.
fn families(faces: &[Face]) -> Vec<Vec<usize>> {
    let upright: Vec<usize> = (0..faces.len()).filter(|f| !faces[*f].style.italic).collect();
    upright.chunk_by(|a, b| faces[*a].family == faces[*b].family).map(<[usize]>::to_vec).collect()
}

/// How different a line may look at most if the letters of a page are not like those of any font,
/// as in handwriting. If it is blackletter, no line can be written. `has_long_s` tells whether it
/// may be that.
fn error_of_unknown(lines: &[Option<Measured>], faces: &[Face], has_long_s: bool) -> Option<f64> {
    let known: Vec<&Measured> = lines.iter().flatten().collect();
    if known.is_empty() {
        return None;
    }
    let votes = votes_of(&known);
    let errors: Vec<(bool, f64)> = (0..faces.len()).map(|f| (faces[f].style.serif, mean_error(&known, &votes, &[f], |l| l.error))).collect();
    let best = |serif: bool| errors.iter().filter(|(s, _)| *s == serif).map(|(_, e)| *e).fold(0.5, f64::min);
    let (serif, other) = (best(true), best(false));
    if has_long_s && serif.max(other) < SERIFS_MATTER * serif.min(other) {
        return Some(0.0);
    }
    (serif.min(other) >= UNKNOWN_FONT).then_some(SIMILAR)
}

/// Find out how to write the lines of a page, so that they look like one document.
/// `usual` is the font most of it has, if that is known already.
fn agree(lines: &[Option<Measured>], faces: &[Face], scale: f64, usual: Option<usize>) -> Vec<Option<Look>> {
    let known: Vec<&Measured> = lines.iter().flatten().collect();
    let error = |line: &Measured, face: usize| line.fits[face].map_or(0.5, |l| l.error.min(0.5));
    let votes = votes_of(&known);
    // Thick ink makes a font with thick letters fit better, so only the shape tells the family.
    let families = families(faces);
    let of_family = |f: &[usize]| mean_error(&known, &votes, f, |l| l.shape) * if faces[f[0]].family < COMMON_FAMILIES { 1.0 } else { LESS_COMMON };
    let family = families.iter().min_by(|a, b| of_family(a).total_cmp(&of_family(b)));
    let total = |face: usize| mean_error(&known, &votes, &[face], |l| l.error);
    let main = usual.or_else(|| family?.iter().copied().min_by(|a, b| total(*a).total_cmp(&total(*b))));
    // The same font in bold, or the normal one of a bold one.
    let sibling = |face: usize| {
        let is_other = |f: &Face| f.family == faces[face].family && f.style.bold != faces[face].style.bold && !f.style.italic;
        faces.iter().position(is_other)
    };
    // Bold lines have more ink than others. So does small print, as ink always spreads
    // a little on paper.
    let of_main = |of: fn(&Look) -> f64| {
        let main = main?;
        let is_like_main = |l: &&&Measured| sibling(main).is_none_or(|s| error(l, main) <= error(l, s));
        let mut like_main: Vec<&&Measured> = known.iter().filter(is_like_main).collect();
        if like_main.is_empty() {
            like_main = known.iter().collect();
        }
        Some(middle_of(like_main.into_iter().filter_map(|l| Some((of(&l.fits[main]?), l.weight()))).collect()))
    };
    let typical = of_main(|l| f64::from(l.ink)).zip(of_main(|l| l.size)).zip(of_main(|l| l.error));
    let typical = typical.map(|((ink, size), error)| Typical { ink, size, error });
    let shape_of = |line: &Measured, family: &[usize]| family.iter().filter_map(|f| line.fits[*f]).map(|l| l.shape).fold(1.0, f64::min);
    let own_family = main.and_then(|m| families.iter().find(|f| f.contains(&m)));
    let fits_better = |line: &Measured, family: &[usize]| {
        let shape = shape_of(line, family);
        line.weight() > SHORT as f64 && shape < SECOND_SIMILAR && own_family.is_some_and(|own| shape < SECOND * shape_of(line, own))
    };
    let gain = |family: &[usize]| known.iter().filter(|l| fits_better(l, family)).count();
    let kind = |family: &[usize]| (faces[family[0]].style.serif, faces[family[0]].style.mono);
    let is_other = |f: &&Vec<usize>| faces[f[0]].family < COMMON_FAMILIES && own_family.is_some_and(|own| kind(own) != kind(f));
    let common = families.iter().filter(is_other);
    let second = common.map(|f| (gain(f), f)).max_by_key(|(n, _)| *n).filter(|(n, _)| *n >= SECOND_LINES).map(|(_, f)| f);
    let choose = |line: &Measured| {
        let best = line.fits.iter().flatten().min_by(|a, b| a.error.total_cmp(&b.error)).copied()?;
        let Some((usual, typical)) = main.and_then(|m| line.fits[m]).zip(typical.as_ref()) else { return Some(best) };
        // Some letters look much the same in many fonts.
        let is_clear = line.weight() >= TRIED_LETTERS || line.weight() > SHORT as f64 && faces[best.face].family == faces[usual.face].family;
        let is_right = best.error < if is_clear { SIMILAR } else { SIMILAR / 2.0 };
        let other = sibling(usual.face).and_then(|f| line.fits[f]);
        let own = match other {
            Some(other) if faces[best.face].family != faces[usual.face].family => usual.error.min(other.error),
            _ => usual.error,
        };
        // One letter alone can look like any font, and some can look like many.
        let is_enough = line.weight() > if own < SIMILAR { SHORT as f64 } else { 1.0 };
        if is_right && is_enough && best.error.max(0.03) < CLEARLY * own {
            return Some(best);
        }
        // A heading can have another font. Its ink says nothing about that, either.
        let shape = |family: &Vec<usize>| family.iter().filter_map(|f| line.fits[*f]).map(|l| l.shape).fold(1.0, f64::min);
        let own = families.iter().find(|f| f.contains(&usual.face)).map_or(1.0, shape);
        if line.weight() >= TRIED_LETTERS
            && let Some(family) = families.iter().min_by(|a, b| shape(a).total_cmp(&shape(b)))
            && shape(family) < SIMILAR
            && shape(family).max(0.03) < CLEARLY * own
        {
            return family.iter().filter_map(|f| line.fits[*f]).min_by(|a, b| a.error.total_cmp(&b.error));
        }
        // A box or what was typed into a form can have another one, too, if several lines say so.
        if let Some(second) = second
            && fits_better(line, second)
        {
            return second.iter().filter_map(|f| line.fits[*f]).min_by(|a, b| a.error.total_cmp(&b.error));
        }
        let other = other.filter(|other| {
            if faces[usual.face].style.bold {
                typical.is_too_thin(&usual, other)
            } else {
                line.weight() > 1.0 && typical.is_too_thick(&usual, other, line.weight() > SHORT as f64)
            }
        });
        Some(other.unwrap_or(usual))
    };
    let mut looks: Vec<Option<Look>> = lines.iter().map(|l| l.as_ref().and_then(choose)).collect();

    // Long lines tell exactly how large and how tilted they are.
    let pairs = || lines.iter().zip(&looks).filter_map(|(line, look)| Some((line.as_ref()?, look.as_ref()?)));
    let mut sizes: Vec<(usize, f64, f64)> =
        pairs().filter(|(line, look)| line.is_long && !look.is_spaced).map(|(line, look)| (look.face, look.size, line.weight())).collect();
    sizes.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let groups: Vec<(usize, f64)> = sizes
        .chunk_by(|a, b| a.0 == b.0 && b.1 < 1.02 * a.1)
        .map(|group| (group[0].0, middle_of(group.iter().map(|(_, size, weight)| (*size, *weight)).collect())))
        .map(|(face, size)| (face, usual_near(size / scale) * scale))
        .collect();
    let usual_size = middle_of(pairs().map(|(line, look)| (look.size, line.weight())).collect());
    // Letters of a font that is only similar can be higher or lower for their width.
    let usual_height = middle_of(pairs().map(|(line, look)| (look.size_by_height / look.size, line.weight())).collect());
    // Compared to one of them, because 180° and -180° are the same on a page that is upside down.
    let angles: Vec<(f64, f64)> = pairs().filter(|(line, _)| line.is_long).map(|(line, _)| (line.angle(), line.weight())).collect();
    let first = angles.first().map_or(0.0, |a| a.0);
    let angle = first + middle_of(angles.iter().map(|(angle, weight)| (between(first, *angle), *weight)).collect());
    let color_of = |line: &Measured, look: &Look| with_strength(line.color, line.paper, strength(look.ink));
    let colors: Vec<(Rgb, f64)> = pairs().map(|(line, look)| (color_of(line, look), line.weight())).collect();
    let color: Rgb = std::array::from_fn(|c| middle_of(colors.iter().map(|(rgb, w)| (f64::from(rgb[c]), *w)).collect()) as f32);
    for (line, look) in lines.iter().zip(&mut looks) {
        let (Some(line), Some(look)) = (line, look) else { continue };
        let (near, turn) = if line.is_long { (0.03, 0.25) } else { (0.1, 3.0) };
        let near = if look.error > SIMILAR { 0.1 } else { near };
        // A little blur already makes one letter alone look larger than it is. So it rather
        // has the size of most others than the one that is closest.
        let is_alone = line.weight() <= 1.0;
        let off = |size: f64, from: f64| from / size - 1.0;
        // In narrow columns, some lines are stretched. Then they are as high as the others.
        let is_as_high = |size: f64| (look.size_by_height / (usual_height * size) - 1.0).abs() < 0.06;
        let is_stretched = |size: f64| line.weight() > 3.0 && is_as_high(size) && (0.0..0.2).contains(&off(size, look.size));
        let (near, wanted) = if is_alone { (-0.03..0.2, usual_size) } else { (-near..near, look.size) };
        let is_near = |size: f64| near.contains(&off(size, look.size)) || is_stretched(size);
        let sizes = groups.iter().filter(|(face, size)| *face == look.face && is_near(*size) && !look.is_spaced);
        look.usual_size = sizes.map(|g| g.1).min_by(|a, b| off(*a, wanted).abs().total_cmp(&off(*b, wanted).abs()));
        let is_like = |own: Rgb| own.iter().zip(&color).all(|(a, b)| (a - b).abs() < 0.2);
        look.color = is_like(color_of(line, look)).then_some(color);
        look.angle = Some(angle).filter(|a| between(line.angle(), *a).abs() < turn);
    }
    let final_size = |look: &Look| look.usual_size.unwrap_or(look.size);
    let all: Vec<(usize, f64)> = looks.iter().flatten().map(|l| (l.face, final_size(l))).collect();
    for look in looks.iter_mut().flatten() {
        let size = final_size(look);
        let is_like = |(face, other): &&(usize, f64)| *face == look.face && (other / size - 1.0).abs() < 0.02;
        let is_as_high = (look.size_by_height / (usual_height * size) - 1.0).abs() < 0.2;
        look.is_usual = is_as_high && all.iter().filter(is_like).count() >= SOME_LINES;
    }
    for (line, look) in lines.iter().zip(&mut looks) {
        let is_sign = |line: &Measured, look: &Look| {
            let is_number = line.words.concat().bytes().all(|b| b.is_ascii_digit());
            line.weight() <= SHORT as f64 && look.size < if is_number { TINY_NUMBER } else { TINY } * usual_size
        };
        if line.as_ref().zip(look.as_ref()).is_some_and(|(line, look)| is_sign(line, look)) {
            *look = None;
        }
    }
    looks
}

/// The size somebody may have chosen, if one is close to what was measured.
fn usual_near(size: f64) -> f64 {
    let half = (2.0 * size).round() / 2.0;
    if (half / size - 1.0).abs() < 0.012 { half } else { (10.0 * size).round() / 10.0 }
}

/// The sum of all values multiplied by those in the same places.
fn product(a: &[f32], b: &[f32]) -> f32 {
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    let rest: f32 = a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum();
    // Eight sums at once take the processor hardly longer than one.
    let mut sums = [0.0; 8];
    for (a, b) in a.iter().zip(b) {
        (0..8).for_each(|i| sums[i] += a[i] * b[i]);
    }
    rest + sums.iter().sum::<f32>()
}

/// The middle one of some values with weights.
fn middle_of(mut values: Vec<(f64, f64)>) -> f64 {
    values.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = values.iter().map(|v| v.1).sum::<f64>() / 2.0;
    let mut sum = 0.0;
    let middle = values.iter().find(|v| {
        sum += v.1;
        sum >= half
    });
    middle.map_or(f64::NAN, |v| v.0)
}

/// The part of the scan around a line.
struct Strip {
    width: usize,
    height: usize,
    rgb: Vec<[f32; 3]>,
    light: Vec<f32>,
    /// How bright the paper is there.
    paper: Vec<f32>,
    /// The color of the box the letters are on, if that is the paper. See [`Strip::lie_on`].
    box_color: Option<[f32; 3]>,
    /// What is around that box.
    beyond: Vec<bool>,
}

impl Strip {
    /// `size` is that of the letters.
    fn new(width: usize, rgb: Vec<[f32; 3]>, size: f64) -> Strip {
        let light: Vec<f32> = rgb.iter().map(|[r, g, b]| 0.3 * r + 0.59 * g + 0.11 * b).collect();
        let height = light.len() / width;
        let paper = usual_around(&light, width, height, (2.0 * size) as usize);
        let beyond = vec![false; light.len()];
        Strip { width, height, rgb, light, paper, box_color: None, beyond }
    }

    /// Cut it out of the page. Also returns where it starts there.
    fn cut(shown: &Shown, area: &Bounds, size: f64) -> Option<(Strip, usize, usize)> {
        let [columns, rows] = shown.image.size.map(|v| v as usize);
        let part = |from: f64, to: f64, start: usize, count: usize| {
            let place = |v: f64| (v.max(0.0) as usize).saturating_sub(start).min(count);
            place(from.floor())..place(to.ceil())
        };
        let (across, down) = (part(area.x0, area.x1, shown.left, columns), part(area.y0, area.y1, shown.top, rows));
        if across.len() < 4 || down.len() < 4 {
            return None;
        }
        let pixels = shown.image.rgba.as_chunks::<4>().0;
        let row = |y: usize| &pixels[y * columns..][across.clone()];
        let rgb: Vec<[f32; 3]> = down.clone().flat_map(row).map(|p| [p[0], p[1], p[2]].map(f32::from)).collect();
        Some((Strip::new(across.len(), rgb, size), shown.left + across.start, shown.top + down.start))
    }

    /// Take a piece of ink for the paper: a box with letters on it that is hardly larger
    /// than they are, so that there is more of something else around it.
    fn lie_on(&mut self, piece: &[usize], size: f64) {
        let usual = |of: &dyn Fn(usize) -> f32| {
            let mut all: Vec<f32> = piece.iter().map(|i| of(*i)).collect();
            let middle = all.len() / 2;
            *all.select_nth_unstable_by(middle, f32::total_cmp).1
        };
        let light = usual(&|i| self.light[i]);
        let color: [f32; 3] = std::array::from_fn(|c| usual(&|i| self.rgb[i][c]));
        // Without its soft edge, and without what has another color.
        let is_solid = |i: &&usize| (self.light[**i] - light).abs() < 0.25 * (self.paper[**i] - light).abs();
        let mut solid = vec![false; self.light.len()];
        piece.iter().filter(is_solid).for_each(|i| solid[*i] = true);
        // Everything that can be reached from outside, but not through a gap that is as
        // narrow as a stroke: that is a letter which touches the edge of the box.
        let stroke = (STROKE * size).ceil() as usize;
        let closed = self.grown(&solid, stroke);
        let is_at_edge = |i: usize| self.neighbors(i).count() < 8;
        let mut beyond = vec![false; solid.len()];
        let mut next: Vec<usize> = (0..solid.len()).filter(|i| !closed[*i] && is_at_edge(*i)).collect();
        while let Some(i) = next.pop() {
            if !std::mem::replace(&mut beyond[i], true) {
                next.extend(self.neighbors(i).filter(|n| !closed[*n] && !beyond[*n]));
            }
        }
        // What was left out before stays so.
        self.beyond = self.grown(&beyond, stroke).iter().zip(&self.beyond).map(|(a, b)| a | b).collect();
        self.paper = vec![light; solid.len()];
        self.box_color = Some(color);
    }

    /// Leave out the other text that starts or ends next to one `end` of a line. It was only
    /// read roughly where that is, but there is a gap between them.
    fn end_at_gap(&mut self, frame: &Affine, end: f64, length: f64, size: f64) {
        let Some(inverse) = frame.invert() else { return };
        let places: Vec<Point> = (0..self.light.len()).map(|i| inverse.apply(self.middle(i))).collect();
        let first = end - BESIDE * size;
        let mut ink = vec![0.0f32; (2.0 * BESIDE * size) as usize + 1];
        for (i, (x, y)) in places.iter().enumerate() {
            if *x >= first && (0.0..0.75 * size).contains(y) && let Some(sum) = ink.get_mut((x - first) as usize) {
                *sum += (self.paper[i] - self.light[i]).abs();
            }
        }
        let (least, most) = ink.iter().fold((f32::MAX, 0.0f32), |(a, b), v| (a.min(*v), b.max(*v)));
        let columns: Vec<usize> = (0..ink.len()).collect();
        let is_empty = |i: &usize| ink[*i] <= least + 0.15 * (most - least);
        let gaps = columns.chunk_by(|a, b| is_empty(a) == is_empty(b)).filter(|gap| is_empty(&gap[0]));
        let Some(gap) = gaps.max_by_key(|gap| gap.len()) else { return };
        let middle = first + (gap[0] + gap[gap.len() - 1] + 1) as f64 / 2.0;
        let is_start = end < length / 2.0;
        for (beyond, (x, _)) in self.beyond.iter_mut().zip(places) {
            *beyond |= if is_start { x < middle } else { x > middle };
        }
    }

    /// Take some ink for something else than letters.
    fn leave_out(&mut self, ink: &[usize]) {
        let mut area = vec![false; self.light.len()];
        ink.iter().for_each(|i| area[*i] = true);
        // With its soft edge.
        let area = self.grown(&area, 2);
        self.beyond.iter_mut().zip(area).for_each(|(beyond, is_near)| *beyond |= is_near);
    }

    /// The pixels of some kind that are next to each other.
    fn pieces(&self, is_meant: impl Fn(usize) -> bool) -> Vec<Vec<usize>> {
        let mut seen = vec![false; self.light.len()];
        let mut out = vec![];
        for first in 0..seen.len() {
            if seen[first] || !is_meant(first) {
                continue;
            }
            seen[first] = true;
            let mut piece = vec![first];
            let mut next = 0;
            while let Some(i) = piece.get(next).copied() {
                next += 1;
                for n in self.neighbors(i) {
                    if !seen[n] && is_meant(n) {
                        seen[n] = true;
                        piece.push(n);
                    }
                }
            }
            out.push(piece);
        }
        out
    }

    fn mean_color(&self, of: &[usize]) -> [f32; 3] {
        std::array::from_fn(|c| of.iter().map(|i| self.rgb[*i][c]).sum::<f32>() / of.len().max(1) as f32)
    }

    fn middle(&self, i: usize) -> Point {
        ((i % self.width) as f64 + 0.5, (i / self.width) as f64 + 0.5)
    }

    /// The pixels next to one, also diagonally.
    fn neighbors(&self, i: usize) -> impl Iterator<Item = usize> + use<> {
        let (x, y, width, height) = (i % self.width, i / self.width, self.width, self.height);
        let rows = y.saturating_sub(1)..(y + 2).min(height);
        rows.flat_map(move |y| (x.saturating_sub(1)..(x + 2).min(width)).map(move |x| y * width + x)).filter(move |n| *n != i)
    }

    /// Everything up to some pixels away as well.
    fn grown(&self, area: &[bool], by: usize) -> Vec<bool> {
        let mut out = area.to_vec();
        for _ in 0..by {
            let edge: Vec<usize> = (0..out.len()).filter(|i| out[*i]).flat_map(|i| self.neighbors(i)).filter(|n| !out[*n]).collect();
            edge.into_iter().for_each(|n| out[n] = true);
        }
        out
    }
}

/// The value most pixels around each pixel have: that of the paper.
fn usual_around(values: &[f32], width: usize, height: usize, tile: usize) -> Vec<f32> {
    let tile = tile.max(8);
    let (columns, rows) = ((width / tile).max(1), (height / tile).max(1));
    let part = |i: usize, count: usize, end: usize| i * tile..if i + 1 == count { end } else { (i + 1) * tile };
    let mut medians = vec![];
    for row in 0..rows {
        for column in 0..columns {
            let mut all: Vec<f32> =
                part(row, rows, height).flat_map(|y| &values[y * width..][part(column, columns, width)]).copied().collect();
            let middle = all.len() / 2;
            medians.push(*all.select_nth_unstable_by(middle, f32::total_cmp).1);
        }
    }
    // The two tiles a place is between, and how far it is from the first one.
    let between = |at: usize, count: usize| {
        let at = ((at as f32 + 0.5) / tile as f32 - 0.5).clamp(0.0, (count - 1) as f32);
        (at as usize, (at as usize + 1).min(count - 1), at.fract())
    };
    let mix = |a: f32, b: f32, k: f32| a + (b - a) * k;
    let mut out = Vec::with_capacity(values.len());
    for y in 0..height {
        let (r0, r1, down) = between(y, rows);
        for x in 0..width {
            let (c0, c1, right) = between(x, columns);
            let row = |r: usize| mix(medians[r * columns + c0], medians[r * columns + c1], right);
            out.push(mix(row(r0), row(r1), down));
        }
    }
    out
}

/// How far values are from the usual one: half of them are at most that far away. The usual one
/// does not have to be the middle one, as blurred letters can cover more than the paper does.
fn spread(values: &mut [f32]) -> f32 {
    values.sort_unstable_by(f32::total_cmp);
    let half = values.len() / 2;
    let widths = values.iter().zip(&values[half..]).map(|(from, to)| to - from);
    widths.min_by(f32::total_cmp).map_or(0.0, |width| width / 2.0)
}

/// Whether a wide piece of ink is a box, and no letters that touch each other. `places` are
/// those of its pixels along the line, and `ink` is how dark they are.
fn is_box(places: &[Point], area: &Bounds, size: f64, ink: impl Iterator<Item = f32>) -> bool {
    let high = area.y1 - area.y0;
    if high < LINE * size {
        return true;
    }
    let mut ends = vec![(f64::MAX, f64::MIN); (area.x1 - area.x0) as usize + 1];
    for (x, y) in places {
        let (low, top) = &mut ends[(x - area.x0) as usize];
        (*low, *top) = (low.min(*y), top.max(*y));
    }
    ends.retain(|(low, top)| low <= top);
    let part = |is_there: &dyn Fn(&(f64, f64)) -> bool| ends.iter().filter(|e| is_there(e)).count() as f64 / ends.len() as f64;
    let near = 0.2 * high;
    if part(&|e| e.0 < area.y0 + near).min(part(&|e| e.1 > area.y1 - near)) < STRAIGHT {
        return false;
    }
    let mut ink: Vec<f32> = ink.collect();
    let middle = ink.len() / 2;
    let usual = *ink.select_nth_unstable_by(middle, f32::total_cmp).1;
    let even = ink.iter().filter(|v| **v > 0.8 * usual).count() as f64 / ink.len() as f64;
    high > LETTERS_ON_BOX * size || even > EVEN
}

/// A piece of ink in columns along the text. Each has some runs of pixels that are next to each
/// other, as numbers of `places`.
struct Columns<'a> {
    places: &'a [Point],
    runs: Vec<Vec<Vec<usize>>>,
}

impl Columns<'_> {
    fn new<'a>(places: &'a [Point], area: &Bounds) -> Columns<'a> {
        let mut columns: Vec<Vec<usize>> = vec![vec![]; (area.x1 - area.x0) as usize + 1];
        (0..places.len()).for_each(|i| columns[(places[i].0 - area.x0) as usize].push(i));
        let runs_of = |mut column: Vec<usize>| {
            column.sort_unstable_by(|a, b| places[*a].1.total_cmp(&places[*b].1));
            column.chunk_by(|a, b| places[*b].1 - places[*a].1 < 1.6).map(<[usize]>::to_vec).collect()
        };
        Columns { places, runs: columns.into_iter().map(runs_of).collect() }
    }

    fn middle(&self, run: &[usize]) -> f64 {
        (self.places[run[0]].1 + self.places[run[run.len() - 1]].1) / 2.0
    }

    fn thickness(&self, run: &[usize]) -> f64 {
        self.places[run[run.len() - 1]].1 - self.places[run[0]].1 + 1.0
    }

    /// The run of a column that is at this height.
    fn at(&self, column: usize, y: f64) -> Option<&[usize]> {
        let far = |run: &[usize]| (self.middle(run) - y).abs() - self.thickness(run) / 2.0;
        let near = self.runs.get(column)?.iter().map(|r| &r[..]).filter(|r| far(r) < 1.0);
        near.min_by(|a, b| far(a).total_cmp(&far(b)))
    }

    /// How a run goes on in the next columns, as far as nothing touches it.
    fn free_from<'a>(&'a self, column: usize, start: &'a [usize], size: f64) -> Vec<&'a [usize]> {
        let mut free = vec![start];
        let mut y = self.middle(start);
        while let Some(run) = self.at(column + free.len(), y) {
            let next = self.middle(run);
            if self.thickness(run) >= RULE_THICKNESS * size || (next - y).abs() > 1.0 {
                break;
            }
            free.push(run);
            y = next;
        }
        free
    }

    /// Follow a line from a height in a column to one of its ends, also behind what touches it.
    fn follow(&self, mut column: usize, mut y: f64, step: isize, turn: f64, usual: f64, on_rule: &mut [bool]) {
        let mut missing = 0;
        while missing < 3 {
            let run = self.at(column, y);
            missing = if run.is_some() { 0 } else { missing + 1 };
            let run = run.unwrap_or_default();
            let is_free = !run.is_empty() && self.thickness(run) < usual + 1.6;
            run.iter().filter(|i| is_free || (self.places[**i].1 - y).abs() <= usual / 2.0).for_each(|i| on_rule[*i] = true);
            if is_free {
                y = (y + self.middle(run)) / 2.0;
            }
            y += turn * step as f64;
            let Some(next) = column.checked_add_signed(step) else { return };
            column = next;
        }
    }
}

/// Which pixels of a piece of ink are a long line that other ink touches, such as the letters
/// it is under. `places` are those of the pixels along the text.
fn rules_in(places: &[Point], area: &Bounds, size: f64) -> Vec<bool> {
    let columns = Columns::new(places, area);
    let mut on_rule = vec![false; places.len()];
    for (column, runs) in columns.runs.iter().enumerate() {
        for start in runs.iter().filter(|r| columns.thickness(r) < RULE_THICKNESS * size) {
            if on_rule[start[0]] {
                continue;
            }
            let free = columns.free_from(column, start, size);
            let from = columns.middle(start);
            let turn = (columns.middle(free[free.len() - 1]) - from) / free.len() as f64;
            let is_on_it = |(i, run): (usize, &&[usize])| (from + turn * i as f64 - columns.middle(run)).abs() < 1.0 + 0.05 * size;
            let is_long = free.len() as f64 >= RULE * size;
            if !is_long || turn.abs() > RULE_TURN || !free.iter().enumerate().all(is_on_it) {
                continue;
            }
            let usual = middle_of(free.iter().map(|r| (columns.thickness(r), 1.0)).collect());
            let half = free.len() / 2;
            for step in [1, -1] {
                columns.follow(column + half, columns.middle(free[half]), step, turn, usual, &mut on_rule);
            }
        }
    }
    on_rule
}

/// What looks like small pictures between the letters: it has another color than most of the
/// ink, or is solid. Both can be paler than the letters, down to `faint`.
fn odd_ones(strip: &Strip, ink: &[f32], faint: f32, inside: &[bool], place: impl Fn(usize) -> Point, size: f64) -> Vec<usize> {
    let paper: Vec<usize> = (0..ink.len()).filter(|i| inside[*i] && ink[*i].abs() < faint).collect();
    let paper = strip.mean_color(&paper);
    // Each piece with what its ink takes away from the paper, however strong that is, and
    // whether it can be a picture.
    let look = |piece: Vec<usize>| {
        let most = piece.iter().map(|i| ink[*i]).fold(0.0, f32::max);
        let full: Vec<usize> = piece.iter().copied().filter(|i| ink[*i] > 0.5 * most).collect();
        let own = strip.mean_color(&full);
        let gone: [f32; 3] = std::array::from_fn(|c| paper[c] - own[c]);
        let length = gone.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
        let area = bounds_of(&full.iter().map(|i| place(*i)).collect::<Vec<_>>());
        let (wide, high) = ((area.x1 - area.x0) / size, (area.y1 - area.y0) / size);
        let is_solid = full.len() as f64 > SOLID * wide * high * size * size;
        let is_small = wide.min(high) > SMALL && wide.max(high) < LARGE;
        (piece, gone.map(|v| v / length), is_small, is_solid)
    };
    let pieces: Vec<_> = strip.pieces(|i| inside[i] && ink[i] > faint).into_iter().map(look).collect();
    let is_same = |a: &[f32; 3], b: &[f32; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>() > SAME_COLOR;
    let alike = |color: &[f32; 3]| pieces.iter().filter(|(_, c, ..)| is_same(c, color)).map(|(p, ..)| p.len()).sum::<usize>();
    let Some((_, usual, ..)) = pieces.iter().max_by_key(|(_, color, ..)| alike(color)) else { return vec![] };
    let is_odd = |(_, color, is_small, is_solid): &&(Vec<usize>, [f32; 3], bool, bool)| *is_small && (*is_solid || !is_same(color, usual));
    pieces.iter().filter(is_odd).flat_map(|(piece, ..)| piece).copied().collect()
}

/// The ink of the line.
struct Letters {
    /// For each pixel, 0 for paper and 1 for ink.
    ink: Vec<f32>,
    /// What belongs to the letters, and what to something else.
    own: Vec<bool>,
    other: Vec<bool>,
    /// What belongs to the letters, but looks like a small picture between them: a heart in
    /// another color, or the square of a legend.
    odd: Vec<usize>,
    /// What has to be hidden.
    hidden: Vec<bool>,
    /// Along the baseline and up from it → pixels of the strip.
    frame: Affine,
    /// Where the letters are in that.
    extent: Bounds,
    size: f64,
    /// Whether there is a box behind the letters or beside them, hardly larger than they are.
    has_box: bool,
    /// How far letters go on behind one of the ends of what was read.
    goes_on: f64,
}

impl Letters {
    /// If they are on a box that is hardly larger than they are, it becomes the paper of
    /// the strip.
    fn find(strip: &mut Strip, frame: &Affine, (x0, x1): (f64, f64), size: f64) -> Result<Letters> {
        let inverse = frame.invert().context("This text is too flat")?;
        let count = strip.light.len();
        let place = |i: usize| inverse.apply(strip.middle(i));
        let is_inside = |(x, y): Point| {
            (x0 - 0.35 * size..x1 + 0.35 * size).contains(&x) && (HEIGHT.0 * size..HEIGHT.1 * size).contains(&y)
        };
        let inside: Vec<bool> = (0..count).map(|i| !strip.beyond[i] && is_inside(place(i))).collect();
        // A box behind all letters covers most of what is between them.
        let is_behind = |area: &Bounds, places: &[Point]| {
            let is_between = |p: &&Point| (x0..x1).contains(&p.0) && (0.0..0.7 * size).contains(&p.1);
            let covered = places.iter().filter(is_between).count() as f64 / (0.7 * size * (x1 - x0));
            area.x0 < x0 + 0.5 * size && area.x1 > x1 - 0.5 * size && covered > 0.4
        };

        // Letters can also be brighter than what is behind them.
        let difference = |i: usize| if strip.beyond[i] { 0.0 } else { strip.paper[i] - strip.light[i] };
        let differences: Vec<f32> = (0..count).map(difference).collect();
        let mut sorted: Vec<f32> = differences.iter().zip(&inside).filter(|(_, is)| **is).map(|(d, _)| *d).collect();
        sorted.sort_by(f32::total_cmp);
        ensure!(sorted.len() > 20, "This text is not on the page");
        let few = sorted.len() * 3 / 100;
        let (bright, dark) = (-sorted[few], sorted[sorted.len() - 1 - few]);
        let (sign, level) = if bright > dark { (-1.0, bright) } else { (1.0, dark) };
        let mut noise: Vec<f32> = (0..count).step_by(3).filter(|i| !strip.beyond[*i]).map(|i| differences[i]).collect();
        let noise = 1.5 * spread(&mut noise);
        ensure!(level > 20.0 && level > 4.0 * noise, "The letters are too pale to be edited");
        let ink: Vec<f32> = differences.iter().map(|d| sign * d / level).collect();

        // Lines that touch letters would make one piece with them.
        let mut on_rule = vec![false; count];
        for piece in strip.pieces(|i| ink[i] > INK) {
            let places: Vec<Point> = piece.iter().map(|i| place(*i)).collect();
            let area = bounds_of(&places);
            if area.x1 - area.x0 < RULE * size || area.y1 - area.y0 < RULE_THICKNESS * size {
                continue;
            }
            for (i, is_rule) in piece.iter().zip(rules_in(&places, &area, size)) {
                on_rule[*i] = is_rule;
            }
        }
        let touches = |piece: &[usize], area: &[bool]| piece.iter().any(|i| strip.neighbors(*i).any(|n| area[n]));
        // They are not equally thick everywhere.
        for piece in strip.pieces(|i| ink[i] > INK && !on_rule[i]) {
            if (piece.len() as f64) < 0.01 * size * size && touches(&piece, &on_rule) {
                piece.iter().for_each(|i| on_rule[*i] = true);
            }
        }

        // Pieces of ink, which are letters or parts of them.
        let (mut own, mut other) = (vec![false; count], strip.beyond.clone());
        other.iter_mut().zip(&on_rule).for_each(|(other, on_rule)| *other |= on_rule);
        let mut has_box = strip.box_color.is_some();
        let mut points: Vec<Point> = vec![];
        let mut goes_on = 0.0f64;
        for piece in strip.pieces(|i| ink[i] > INK && !on_rule[i]) {
            let places: Vec<Point> = piece.iter().map(|i| place(*i)).collect();
            let area = bounds_of(&places);
            let (wide, high) = ((area.x1 - area.x0) / size, (area.y1 - area.y0) / size);
            // Lines under the text or beside it, and boxes around it, which are mostly empty.
            let filled = piece.len() as f64 / (wide * high * size * size).max(1.0);
            let is_rule = wide > 3.0 && high < 0.2 || wide < 0.15 && high > 1.3 || wide > 2.0 && filled < 0.18 || high > 1.4;
            let sum = places.iter().fold((0.0, 0.0), |sum, p| (sum.0 + p.0, sum.1 + p.1));
            let center = (sum.0 / places.len() as f64, sum.1 / places.len() as f64);
            // The side of a table that is next to the text.
            let is_side = (wide < 0.15 && high > 0.9 || !(x0..x1).contains(&center.0)) && touches(&piece, &on_rule);
            let is_in_line = !is_rule && !is_side && is_inside(center);
            let is_box = wide > 2.0 && filled > BOX && is_box(&places, &area, size, piece.iter().map(|i| ink[*i]));
            // White letters on a narrow dark box: it is their paper, and not the ink.
            if is_box && strip.box_color.is_none() && is_behind(&area, &places) {
                strip.lie_on(&piece, size);
                return Letters::find(strip, frame, (x0, x1), size);
            }
            has_box |= is_box && is_in_line;
            let is_own = is_in_line && !is_box;
            // A letter that touches one of another line.
            if high > 1.4 && (0.2..1.5).contains(&wide) && filled > 0.18 {
                piece.iter().for_each(|i| if inside[*i] { own[*i] = true } else { other[*i] = true });
                continue;
            }
            let list = if is_own { &mut own } else { &mut other };
            piece.iter().for_each(|i| list[*i] = true);
            // Only where all letters are, as a line below them may be longer.
            let is_middle = |p: &&Point| is_own && (0.1 * size..0.5 * size).contains(&p.1);
            goes_on = places.iter().filter(is_middle).fold(goes_on, |most, p| most.max(x0 - p.0).max(p.0 - x1));
            // Dust says nothing about the letters.
            if is_own && piece.len() as f64 > 0.004 * size * size {
                points.extend(places);
            }
        }
        ensure!(points.len() > 10, "There are no letters in the picture here");

        let near_other = strip.grown(&other, 2);
        let faint = (3.5 * noise / level).max(0.12);
        let is_faint = |i: usize| inside[i] && ink[i] > faint && !near_other[i];
        let odd = odd_ones(strip, &ink, faint, &inside, place, size);
        let hidden: Vec<bool> = (0..count).map(|i| own[i] || is_faint(i)).collect();
        let mut hidden = strip.grown(&hidden, (0.06 * size).round().clamp(1.0, 5.0) as usize);
        hidden.iter_mut().zip(&other).for_each(|(hidden, other)| *hidden &= !other);

        let turn = tilt(&points, size);
        let back = turn.invert().context("This text is too flat")?;
        let straight: Vec<Point> = points.iter().map(|p| back.apply(*p)).collect();
        Ok(Letters { ink, own, other, odd, hidden, frame: turn.then(frame), extent: bounds_of(&straight), size, has_box, goes_on })
    }

    /// The letters as if they were written straight.
    fn straight(&self, strip: &Strip) -> Raster {
        let margin = 0.5 * self.size;
        let e = &self.extent;
        let mut out = Raster::new((e.x0 - 4.0).floor(), (e.y0 - margin).floor(), e.x1 + 4.0, e.y1 + margin);
        let own = strip.grown(&self.own, 2);
        let ink = |x: isize, y: isize| {
            let is_there = (0..strip.width as isize).contains(&x) && (0..strip.height as isize).contains(&y);
            let i = if is_there { y as usize * strip.width + x as usize } else { return 0.0 };
            if own[i] && !self.other[i] { self.ink[i].clamp(0.0, 1.0) } else { 0.0 }
        };
        for row in 0..out.height {
            for column in 0..out.width {
                let (x, y) = self.frame.apply((out.x0 + column as f64 + 0.5, out.y0 + row as f64 + 0.5));
                let (x, y) = (x - 0.5, y - 0.5);
                let (kx, ky) = ((x - x.floor()) as f32, (y - y.floor()) as f32);
                let (x, y) = (x.floor() as isize, y.floor() as isize);
                let above = ink(x, y) * (1.0 - kx) + ink(x + 1, y) * kx;
                let below = ink(x, y + 1) * (1.0 - kx) + ink(x + 1, y + 1) * kx;
                out.values[row * out.width + column] = above * (1.0 - ky) + below * ky;
            }
        }
        out
    }

    /// How much stronger the ink could be, until it is black.
    fn reserve(&self, strip: &Strip) -> f64 {
        let full = (0..strip.light.len()).filter(|i| self.own[*i] && self.ink[*i] > 0.85);
        let (paper, light, count) = full.fold((0.0, 0.0, 0.0), |s, i| (s.0 + strip.paper[i], s.1 + strip.light[i], s.2 + 1.0f32));
        // White letters are as white as they can be.
        if light >= paper || count == 0.0 { 1.0 } else { f64::from(paper / (paper - light)) }
    }

    /// The color of the ink, and how bright the paper behind it is.
    fn color(&self, strip: &Strip) -> (Rgb, f32) {
        let full: Vec<usize> = (0..strip.rgb.len()).filter(|i| self.own[*i] && self.ink[*i] > 0.85).collect();
        let mean = |of: &dyn Fn(usize) -> f32| full.iter().map(|i| of(*i)).sum::<f32>() / full.len().max(1) as f32 / 255.0;
        (std::array::from_fn(|c| mean(&|i| strip.rgb[i][c])), mean(&|i| strip.paper[i]))
    }

    /// Paper for all places where the ink was, and where it goes in the strip.
    fn patch(&self, strip: &Strip) -> (NewPicture, Affine) {
        let near_other = strip.grown(&self.other, 1);
        let near_ink: Vec<bool> = self.hidden.iter().zip(near_other).map(|(hidden, other)| *hidden || other).collect();
        let near_ink = strip.grown(&near_ink, 1);
        let paper = Paper::new(strip, &near_ink, self.size);
        // Where to look for a piece of paper to copy. Always in the same order, so that
        // pixels next to each other come from the same place, and the grain with them.
        let ways: Vec<(isize, isize)> = [0.4, 0.6, 0.8, 1.0, 1.3, 1.6, 2.0, 2.5, 3.0, 4.0]
            .into_iter()
            .flat_map(|far| {
                let around = [(0.0, -1.0), (0.0, 1.0), (0.7, -0.7), (-0.7, 0.7), (-0.7, -0.7), (0.7, 0.7), (1.0, 0.0), (-1.0, 0.0)];
                around.map(|(x, y)| (x * far, y * far))
            })
            .map(|(x, y)| ((x * self.size) as isize, (y * self.size) as isize))
            .collect();

        let used = (0..self.hidden.len()).filter(|i| self.hidden[*i]);
        let used: Vec<Point> = used.map(|i| ((i % strip.width) as f64, (i / strip.width) as f64)).collect();
        let area = bounds_of(&used);
        let (left, top) = (area.x0 as usize, area.y0 as usize);
        let (width, height) = (area.x1 as usize + 1 - left, area.y1 as usize + 1 - top);
        let mut pixels = Vec::with_capacity(4 * width * height);
        for i in (0..height).flat_map(|y| (0..width).map(move |x| (top + y) * strip.width + left + x)) {
            let (x, y) = ((i % strip.width) as isize, (i / strip.width) as isize);
            let mut color = paper.colors[i];
            if self.hidden[i] {
                let from = ways.iter().find_map(|(dx, dy)| {
                    let (x, y) = (x + dx, y + dy);
                    let is_there = (0..strip.width as isize).contains(&x) && (0..strip.height as isize).contains(&y);
                    is_there.then(|| y as usize * strip.width + x as usize).filter(|i| !near_ink[*i])
                });
                if let Some(from) = from {
                    let grain = paper.grain(strip, from);
                    color = std::array::from_fn(|c| color[c] + grain[c]);
                }
            }
            pixels.extend(color.map(|v| v.round().clamp(0.0, 255.0) as u8));
            pixels.push(if self.hidden[i] { 255 } else { 0 });
        }
        let all = pixels.as_chunks::<4>().0;
        let is_gray = all.iter().all(|[r, g, b, _]| r.abs_diff(*g) <= 1 && g.abs_diff(*b) <= 1);
        let (w, h) = (width as u32, height as u32);
        let at = |x: u32, y: u32| all[y as usize * width + x as usize];
        let image: DynamicImage = if is_gray {
            image::GrayAlphaImage::from_fn(w, h, |x, y| LumaA([at(x, y)[1], at(x, y)[3]])).into()
        } else {
            image::RgbaImage::from_fn(w, h, |x, y| Rgba(at(x, y))).into()
        };
        let place = Affine::new(width as f64, 0.0, 0.0, -(height as f64), left as f64, (top + height) as f64);
        (NewPicture::from_pixels(&image, None).packed(PATCH_QUALITY), place)
    }
}

/// A blurred letter is wider, but paler. The new ones are neither. `strength` is how
/// much more ink there was than thin and sharp letters would have.
fn with_strength(color: Rgb, paper: f32, strength: f32) -> Rgb {
    let color = color.map(|c| (paper + (c - paper) * strength).clamp(0.0, 1.0));
    let gray = color.iter().sum::<f32>() / 3.0;
    // No cast of the scanner on black letters.
    if color.iter().all(|c| (c - gray).abs() < 0.04) { [gray; 3] } else { color }
}

fn bounds_of(points: &[Point]) -> Bounds {
    let mut out = Bounds::EMPTY;
    out.add(points);
    out
}

/// How a line has to be turned to be written straight, from how well its letters
/// stand on one line. What recognized it only knows that roughly.
fn tilt(points: &[Point], size: f64) -> Affine {
    let area = bounds_of(points);
    let turn = |degrees: f64| Affine::rotate_deg(degrees).around(((area.x0 + area.x1) / 2.0, 0.0));
    // Short words may just as well have long letters at one end.
    if area.x1 - area.x0 < LONG * size {
        return Affine::IDENTITY;
    }
    let sharpness = |degrees: f64| {
        let back = turn(-degrees);
        let lowest = area.y0 - 3.0 * size - 0.03 * (area.x1 - area.x0);
        let mut rows = vec![0.0f64; (area.y1 + 3.0 * size + 0.03 * (area.x1 - area.x0) - lowest) as usize + 2];
        for p in points {
            let at = (back.apply(*p).1 - lowest).max(0.0);
            // Shared by two rows, or the result would depend on where they begin.
            for (row, part) in [(at as usize, 1.0 - at.fract()), (at as usize + 1, at.fract())] {
                if let Some(row) = rows.get_mut(row) {
                    *row += part;
                }
            }
        }
        rows.iter().map(|r| r * r).sum::<f64>()
    };
    let best = |middle: f64, step: f64, steps: i32| {
        let all = (-steps..=steps).map(|i| middle + f64::from(i) * step);
        all.map(|d| (sharpness(d), d)).max_by(|a, b| a.0.total_cmp(&b.0)).map_or(middle, |b| b.1)
    };
    turn(best(best(0.0, 0.1, 15), 0.02, 5))
}

/// The paper without its grain, also behind the ink. It can be a photo.
struct Paper {
    colors: Vec<[f32; 3]>,
    /// The most that grain differs from it. More than that is a part of a photo.
    max_grain: f32,
}

impl Paper {
    /// `size` is that of the letters.
    fn new(strip: &Strip, is_ink: &[bool], size: f64) -> Paper {
        // How far around each pixel the grain is evened out.
        let reach = (0.06 * size).clamp(2.0, 4.0) as usize;
        let means = Means::new(strip.width, strip.height, |i| (!is_ink[i]).then(|| strip.rgb[i].map(f64::from)));
        // A small box may have no place that is far enough from all ink.
        let unknown = strip.box_color.unwrap_or([255.0; 3]);
        let color = |i: usize| means.around(i, reach).filter(|_| !is_ink[i]).map_or(unknown, |mean| mean.map(|v| v as f32));
        let mut colors: Vec<[f32; 3]> = (0..is_ink.len()).map(color).collect();
        fill_gaps(&mut colors, is_ink, strip.width);
        continue_lines(&mut colors, is_ink, strip.width, (0.3 * size) as usize);
        let differences = (0..is_ink.len()).filter(|i| !is_ink[*i]).map(|i| (strip.rgb[i][1] - colors[i][1]).abs());
        let mut differences: Vec<f32> = differences.collect();
        let middle = differences.len() / 2;
        let usual = if differences.is_empty() { 0.0 } else { *differences.select_nth_unstable_by(middle, f32::total_cmp).1 };
        Paper { colors, max_grain: 4.0 * usual }
    }

    /// How a pixel differs from the paper around it.
    fn grain(&self, strip: &Strip, i: usize) -> [f32; 3] {
        std::array::from_fn(|c| (strip.rgb[i][c] - self.colors[i][c]).clamp(-self.max_grain, self.max_grain))
    }
}

/// The means of some values in squares around pixels, however large those are.
struct Means {
    /// Sums of the values and their number above and left of each corner.
    sums: Vec<[f64; 4]>,
    width: usize,
    height: usize,
}

impl Means {
    fn new(width: usize, height: usize, values: impl Fn(usize) -> Option<[f64; 3]>) -> Means {
        let mut sums = vec![[0.0; 4]; (width + 1) * (height + 1)];
        for y in 0..height {
            let mut row = [0.0; 4];
            for x in 0..width {
                if let Some([a, b, c]) = values(y * width + x) {
                    [a, b, c, 1.0].iter().zip(&mut row).for_each(|(v, sum)| *sum += v);
                }
                let above = sums[y * (width + 1) + x + 1];
                sums[(y + 1) * (width + 1) + x + 1] = std::array::from_fn(|c| above[c] + row[c]);
            }
        }
        Means { sums, width, height }
    }

    fn around(&self, i: usize, reach: usize) -> Option<[f64; 3]> {
        let (x, y) = (i % self.width, i / self.width);
        let (x0, y0) = (x.saturating_sub(reach), y.saturating_sub(reach));
        let (x1, y1) = ((x + reach + 1).min(self.width), (y + reach + 1).min(self.height));
        let corner = |x: usize, y: usize| &self.sums[y * (self.width + 1) + x];
        let sum = |c: usize| corner(x1, y1)[c] - corner(x0, y1)[c] - corner(x1, y0)[c] + corner(x0, y0)[c];
        (sum(3) > 0.5).then(|| std::array::from_fn(|c| sum(c) / sum(3)))
    }
}

/// If a photo has stripes or edges around gaps that are filled already, let them go on
/// there. `reach` is how far around each pixel to look for them.
fn continue_lines(colors: &mut [[f32; 3]], is_gap: &[bool], width: usize, reach: usize) {
    let height = is_gap.len() / width;
    let light = |i: usize| f64::from(colors[i].iter().sum::<f32>());
    // How the light changes from left to right and from top to bottom: both squares, and
    // the product.
    let change = |i: usize| {
        let (x, y) = (i % width, i / width);
        let is_inside = x > 0 && y > 0 && x + 1 < width && y + 1 < height;
        if !is_inside || [i, i - 1, i + 1, i - width, i + width].iter().any(|n| is_gap[*n]) {
            return None;
        }
        let (across, down) = (light(i + 1) - light(i - 1), light(i + width) - light(i - width));
        Some([across * across, down * down, across * down])
    };
    let changes = Means::new(width, height, change);
    let color = |i: usize| {
        let [across, down, both] = changes.around(i, reach)?;
        if across + down < 1e-6 {
            return None;
        }
        // From 0, all directions are the same, to 1, there is only one.
        let clear = (across - down).hypot(2.0 * both) / (across + down);
        // Along a stripe, the light does not change.
        let (sin, cos) = (0.5 * (2.0 * both).atan2(across - down)).sin_cos();
        let end = |sign: f64| {
            let place = |step: usize| {
                let far = sign * step as f64;
                let (x, y) = ((i % width) as f64 - sin * far, (i / width) as f64 + cos * far);
                let (x, y) = (x.round(), y.round());
                let is_there = x >= 0.0 && y >= 0.0 && x < width as f64 && y < height as f64;
                is_there.then(|| (step as f32, y as usize * width + x as usize))
            };
            (1..=4 * reach).map_while(place).find(|(_, n)| !is_gap[*n])
        };
        let ((a, from), (b, to)) = (end(-1.0)?, end(1.0)?);
        let share = (clear * clear) as f32;
        let mix = |a: f32, b: f32, k: f32| a + (b - a) * k;
        Some((i, std::array::from_fn(|c| mix(colors[i][c], mix(colors[from][c], colors[to][c], a / (a + b)), share))))
    };
    let new: Vec<(usize, [f32; 3])> = (0..is_gap.len()).filter(|i| is_gap[*i]).filter_map(color).collect();
    new.into_iter().for_each(|(i, color)| colors[i] = color);
}

/// Let the colors around gaps go on in them, so that nobody sees where they were.
fn fill_gaps(colors: &mut [[f32; 3]], is_gap: &[bool], width: usize) {
    const ROUNDS: usize = 12;
    let gaps: Vec<usize> = (0..is_gap.len()).filter(|i| is_gap[*i]).collect();
    if gaps.is_empty() || gaps.len() == is_gap.len() {
        return;
    }
    // Roughly first, in a picture of half the size, where the gaps are smaller.
    let height = is_gap.len() / width;
    let (half_width, half_height) = (width.div_ceil(2), height.div_ceil(2));
    let half = |i: usize| i / width / 2 * half_width + i % width / 2;
    let mut sums = vec![[0.0f32; 4]; half_width * half_height];
    for i in (0..is_gap.len()).filter(|i| !is_gap[*i]) {
        let [r, g, b] = colors[i];
        [r, g, b, 1.0].iter().zip(&mut sums[half(i)]).for_each(|(v, sum)| *sum += v);
    }
    let mut small: Vec<[f32; 3]> = sums.iter().map(|[r, g, b, count]| [r, g, b].map(|v| v / count.max(1.0))).collect();
    let is_small_gap: Vec<bool> = sums.iter().map(|s| s[3] == 0.0).collect();
    fill_gaps(&mut small, &is_small_gap, half_width);
    gaps.iter().for_each(|i| colors[*i] = small[half(*i)]);
    // Then each pixel becomes the mean of those beside it, again and again.
    for round in 0..ROUNDS {
        let mut even_out = |i: usize| {
            let (x, y) = (i % width, i / width);
            let beside = [(x > 0).then(|| i - 1), (x + 1 < width).then_some(i + 1), (y > 0).then(|| i - width), (y + 1 < height).then_some(i + width)];
            let count = beside.iter().flatten().count() as f32;
            colors[i] = std::array::from_fn(|c| beside.iter().flatten().map(|n| colors[*n][c]).sum::<f32>() / count);
        };
        // From both ends in turn, or the colors would drift in one direction.
        if round % 2 == 0 { gaps.iter().for_each(|i| even_out(*i)) } else { gaps.iter().rev().for_each(|i| even_out(*i)) }
    }
}

// ---- finding the font ----------------------------------------------------

/// Letters in gray, along their baseline. Rows go up from it.
#[derive(Clone)]
struct Raster {
    x0: f64,
    y0: f64,
    width: usize,
    height: usize,
    values: Vec<f32>,
}

impl Raster {
    fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Raster {
        let (width, height) = ((x1 - x0).ceil().max(1.0) as usize, (y1 - y0).ceil().max(1.0) as usize);
        Raster { x0, y0, width, height, values: vec![0.0; width * height] }
    }

    /// Fill what is inside of some edges.
    fn fill(&mut self, edges: &[[Point; 2]]) {
        const PARTS: usize = 4;
        for part in 0..self.height * PARTS {
            let y = self.y0 + (part as f64 + 0.5) / PARTS as f64;
            let mut crossings: Vec<(f64, i32)> = vec![];
            for [a, b] in edges {
                if (a.1 <= y) != (b.1 <= y) {
                    let x = a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0);
                    crossings.push((x - self.x0, if a.1 < b.1 { 1 } else { -1 }));
                }
            }
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let row = &mut self.values[part / PARTS * self.width..][..self.width];
            let mut winding = 0;
            for pair in crossings.windows(2) {
                winding += pair[0].1;
                let (from, to) = (pair[0].0.max(0.0), pair[1].0.min(self.width as f64));
                if winding == 0 || from >= to {
                    continue;
                }
                for (x, value) in row.iter_mut().enumerate().take(to.ceil() as usize).skip(from as usize) {
                    let covered = to.min(x as f64 + 1.0) - from.max(x as f64);
                    *value += covered as f32 / PARTS as f32;
                }
            }
        }
    }

    /// Make it a little less sharp.
    fn blur(&mut self) {
        let mut out = vec![0.0; self.values.len()];
        if self.width < 3 {
            self.values = out;
            return;
        }
        let sum = |v: &[f32]| v[0] + 2.0 * v[1] + v[2];
        for (y, row) in out.chunks_exact_mut(self.width).enumerate().take(self.height.saturating_sub(1)).skip(1) {
            let [above, own, below] = [y - 1, y, y + 1].map(|y| self.values[y * self.width..][..self.width].windows(3));
            for (((value, a), b), c) in row[1..].iter_mut().zip(above).zip(own).zip(below) {
                *value = (sum(a) + 2.0 * sum(b) + sum(c)) / 16.0;
            }
        }
        self.values = out;
    }

    /// Half as wide and high.
    fn halved(&self) -> Raster {
        let (width, height) = (self.width.div_ceil(2), self.height.div_ceil(2));
        let mut values = vec![0.0; width * height];
        for (y, row) in self.values.chunks_exact(self.width).enumerate() {
            for (value, two) in values[y / 2 * width..].iter_mut().zip(row.chunks(2)) {
                *value += two.iter().sum::<f32>() / 4.0;
            }
        }
        Raster { x0: self.x0 / 2.0, y0: self.y0 / 2.0, width, height, values }
    }

    /// How much this and other letters share if those are moved up by some rows. Both
    /// have the same width.
    fn shared(&self, other: &Raster, up: isize) -> f32 {
        let rows = self.values.chunks_exact(self.width).enumerate();
        let other_row = |i: usize| {
            let row = usize::try_from(i as isize - up).ok().filter(|r| *r < other.height)?;
            Some(&other.values[row * other.width..][..other.width])
        };
        rows.filter_map(|(i, row)| Some(product(row, other_row(i)?))).sum()
    }

    /// By how many rows to move other letters up so that both share the most, and how
    /// much that is. To try every row would take seconds for the letters of a title.
    fn best_place(&self, other: &Raster) -> Option<(isize, f32)> {
        let ups = if self.height > MANY_ROWS {
            let near = 2 * self.halved().best_place(&other.halved())?.0;
            near - 3..near + 4
        } else {
            1 - other.height as isize..self.height as isize
        };
        ups.map(|up| (up, self.shared(other, up))).max_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// As if the ink had spread on the paper, until there is that much of it.
    fn thickened(&self, ink: f32) -> Raster {
        let sum = |values: &[f32]| values.iter().sum::<f32>();
        let mut values = self.values.clone();
        // Strokes that are wider than some pixels belong to another font.
        for _ in 0..4 {
            let missing = ink - sum(&values);
            if missing <= 0.0 {
                break;
            }
            let at = |x: usize, y: usize| values[y * self.width + x];
            let widest = |i: usize| {
                let (x, y) = (i % self.width, i / self.width);
                let beside = at(x.saturating_sub(1), y).max(at((x + 1).min(self.width - 1), y));
                beside.max(at(x, y.saturating_sub(1))).max(at(x, (y + 1).min(self.height - 1))).max(at(x, y))
            };
            let wider: Vec<f32> = (0..values.len()).map(widest).collect();
            let part = (missing / (sum(&wider) - sum(&values)).max(1e-6)).min(1.0);
            values.iter_mut().zip(wider).for_each(|(v, wide)| *v += part * (wide - *v));
        }
        Raster { values, ..*self }
    }

    /// Moved up by some rows, to where another one is.
    fn moved_to(&self, other: &Raster, up: isize) -> Raster {
        let mut values = vec![0.0; other.values.len()];
        for (i, row) in values.chunks_exact_mut(other.width).enumerate() {
            if let Some(own) = usize::try_from(i as isize - up).ok().filter(|r| *r < self.height) {
                row.copy_from_slice(&self.values[own * self.width..][..self.width]);
            }
        }
        Raster { values, ..*other }
    }

    /// This and other letters in the same place, no larger than it takes to compare them, and
    /// the size they have then.
    fn to_compare(&self, other: Raster, mut size: f64) -> (Cow<'_, Raster>, Raster, f64) {
        let (mut own, mut other) = (Cow::Borrowed(self), other);
        while size > COMPARED_SIZE {
            own = Cow::Owned(own.halved());
            other = other.halved();
            size /= 2.0;
        }
        (own, other, size)
    }

    /// How alike this and other letters in the same place are, from 0 to 1. `size` is that of
    /// the letters. It is not known how blurred the scan is, so the best result counts.
    fn alike(&self, mut other: Raster, size: f64) -> f32 {
        let length = |r: &Raster| product(&r.values, &r.values).sqrt();
        let whole = length(self);
        let mut best = 0.0f32;
        for _ in 0..(BLURS * (size / BLURRED_SIZE).powi(2)).max(BLURS).round() as usize {
            let alike = product(&self.values, &other.values) / (whole * length(&other)).max(1e-6);
            // More blur than the scan has makes them differ more and more.
            if alike < best {
                break;
            }
            best = alike;
            other.blur();
        }
        best
    }

    /// From the lowest to the highest ink.
    fn ink_height(&self) -> f64 {
        let has_ink = |row: &[f32]| row.iter().any(|v| *v > INK);
        let rows: Vec<usize> = self.values.chunks_exact(self.width).enumerate().filter(|(_, row)| has_ink(row)).map(|(i, _)| i).collect();
        rows.first().zip(rows.last()).map_or(0.0, |(a, b)| (b - a + 1) as f64)
    }

    /// The columns between two places.
    fn part(&self, from: f64, to: f64) -> Raster {
        let place = |x: f64| ((x - self.x0).max(0.0) as usize).min(self.width);
        let columns = place(from - 3.0)..place(to + 3.0).max(place(from - 3.0) + 1).min(self.width);
        let values = self.values.chunks_exact(self.width).flat_map(|row| &row[columns.clone()]).copied().collect();
        Raster { x0: self.x0 + columns.start as f64, width: columns.len(), values, ..*self }
    }

    /// Where there is ink, from left to right: single letters, or some that touch.
    fn pieces(&self) -> Vec<(f64, f64)> {
        let has_ink = |x: usize| (0..self.height).any(|y| self.values[y * self.width + x] > INK);
        let columns: Vec<usize> = (0..self.width).filter(|x| has_ink(*x)).collect();
        let place = |x: usize| self.x0 + x as f64;
        columns.chunk_by(|a, b| a + 1 == *b).map(|c| (place(c[0]), place(c[c.len() - 1] + 1))).collect()
    }

    /// The same places, but they also end within a column: the less ink it has, the closer the
    /// end is to the rest.
    fn exact(&self, pieces: &[(f64, f64)]) -> Vec<(f64, f64)> {
        let ink = |x: f64| {
            let column = Some(x - self.x0).filter(|x| (0.0..self.width as f64).contains(x));
            column.map_or(0.0, |x| self.values.iter().skip(x as usize).step_by(self.width).copied().fold(0.0, f32::max))
        };
        let inwards = |last: f64, outside: f64| 1.0 - f64::from(ink(last) + ink(outside));
        let exact = |(a, b): &(f64, f64)| (a + inwards(*a, a - 1.0), b - inwards(b - 1.0, *b));
        pieces.iter().map(|p| Some(exact(p)).filter(|(a, b)| a < b).unwrap_or(*p)).collect()
    }
}

/// Where the words are, if there are gaps for all of them. `widths` are those they
/// have in a font, in parts of its size.
fn find_words(pieces: &[(f64, f64)], widths: &[f64]) -> Option<Vec<(f64, f64)>> {
    // Very faint letters are not found at all.
    if pieces.is_empty() {
        return None;
    }
    let mut gaps: Vec<usize> = (1..pieces.len()).collect();
    gaps.sort_by(|a, b| (pieces[*a].0 - pieces[a - 1].1).total_cmp(&(pieces[*b].0 - pieces[b - 1].1)));
    // The largest ones. Each is the number of the first piece of a word.
    let mut cuts = gaps.split_off(gaps.len().checked_sub(widths.len() - 1)?);
    cuts.sort_unstable();
    cuts.insert(0, 0);
    cuts.push(pieces.len());
    let place = |from: usize, to: usize| (pieces[from].0, pieces[to - 1].1);
    let wide: f64 = cuts.windows(2).map(|w| place(w[0], w[1])).map(|(a, b)| b - a).sum();
    let size = wide / widths.iter().sum::<f64>();
    // Between two digits there can be just as much space, so the words also have to
    // be as long as they should.
    let off = |from: usize, to: usize, word: usize| {
        let (a, b) = place(from, to);
        (b - a - widths[word] * size).powi(2)
    };
    for _ in 0..3 {
        for word in 1..widths.len() {
            let (before, after) = (cuts[word - 1], cuts[word + 1]);
            let cost = |cut: usize| off(before, cut, word - 1) + off(cut, after, word);
            let best = (before + 1..after).min_by(|a, b| cost(*a).total_cmp(&cost(*b)))?;
            // Only if there is a clear reason.
            if cost(best) + (0.3 * size).powi(2) < cost(cuts[word]) {
                cuts[word] = best;
            }
        }
    }
    Some(cuts.windows(2).map(|w| place(w[0], w[1])).collect())
}

/// Words with the same gap between all that are next to each other, because each one
/// is only measured roughly. Columns of a table keep their distance. `starts` are
/// where each word starts if its left or its right end is where it should be.
/// Returns nothing if the words are somewhere else, so they are not what was measured.
fn evenly_spaced(starts: &[(f64, f64)], widths: &[f64], size: f64) -> Option<Vec<f64>> {
    let middle = |i: usize| (starts[i].0 + starts[i].1) / 2.0;
    let gaps: Vec<f64> = (1..starts.len()).map(|i| middle(i) - middle(i - 1) - widths[i - 1]).collect();
    let mut sorted = gaps.clone();
    sorted.sort_by(f64::total_cmp);
    let usual = sorted.get(sorted.len().saturating_sub(1) / 2).copied().unwrap_or(0.0);
    let mut out: Vec<f64> = vec![];
    while out.len() < starts.len() {
        let first = out.len();
        let count = 1 + gaps[first..].iter().take_while(|g| **g < usual + 0.3 * size).count();
        if count == 1 {
            out.push(middle(first));
            continue;
        }
        // Both ends stay where they are, so that the edges of a paragraph are straight.
        let last = first + count - 1;
        let words: f64 = widths[first..last].iter().sum();
        let gap = ((starts[last].1 - starts[first].0 - words) / (count - 1) as f64).max(0.12 * size);
        let mut x = starts[first].0;
        for width in &widths[first..=last] {
            out.push(x);
            x += width + gap;
        }
    }
    out.iter().enumerate().all(|(i, x)| (x - middle(i)).abs() < 0.6 * size).then_some(out)
}

/// How much more ink there is than thin and sharp letters would have.
fn strength(ink: f32) -> f32 {
    ink.clamp(1.0, 5.0)
}

/// How much better than others a font has to fit.
fn doubt(style: Style, strength: f64, reserve: f64) -> f64 {
    // Thin letters cannot have more ink than black ones.
    let too_thin = (strength / reserve).max(1.0);
    // And bold ones that are pale are rather thin ones that are blurred.
    let too_pale = if style.bold { (reserve / strength).clamp(1.0, 1.5) } else { 1.0 };
    too_thin * too_pale * if style.bold || style.italic { UNUSUAL } else { 1.0 }
}

/// The results for the numbers of all fonts, in their order. Somebody may be waiting for
/// them, so some threads share the work.
fn for_each<T: Send>(faces: &[Face], of: impl Fn(usize) -> T + Sync) -> Vec<T> {
    const THREADS: usize = 4;
    let numbers: Vec<usize> = (0..faces.len()).collect();
    let of = &of;
    std::thread::scope(|scope| {
        let part = |part: &[usize]| {
            let part = part.to_vec();
            scope.spawn(move || part.into_iter().map(of).collect::<Vec<T>>())
        };
        let parts: Vec<_> = numbers.chunks(faces.len().div_ceil(THREADS).max(1)).map(part).collect();
        parts.into_iter().flat_map(|p| p.join().expect("comparing fonts does not fail")).collect()
    })
}

/// How the text of a line fits to it in some font.
struct Fit {
    /// Whether one of its words takes more space than its letters do.
    lacks_letters: bool,
    size: f64,
    size_by_height: f64,
    spacing: f64,
    baseline: f64,
    /// The words with the numbers of their fonts, and where they start.
    words: Vec<(usize, String)>,
    starts: Vec<f64>,
    widths: Vec<f64>,
    /// From where to where they were found.
    places: Vec<(f64, f64)>,
    /// How different it looks. 0 is the same.
    error: f64,
    /// The same if the ink of the scan had spread as little as that of the font.
    shape: f64,
    /// How much ink the scan has, compared to the letters of the font.
    ink: f32,
}

impl Fit {
    /// All words in the same font. `usual` is about the size.
    fn of_line(fonts: &SystemFonts, faces: &[Face], face: usize, shown: &Raster, words: &[String], usual: f64) -> Option<Fit> {
        let words: Vec<(usize, String)> = words.iter().map(|w| (face, w.clone())).collect();
        Fit::best(fonts, shown, &words, faces, usual, None)
    }

    /// `known` is the size, if other lines tell.
    fn best(fonts: &SystemFonts, shown: &Raster, words: &[(usize, String)], faces: &[Face], usual: f64, known: Option<f64>) -> Option<Fit> {
        let pieces = shown.pieces();
        // One pixel is much for some small letters, but it does not matter in a longer line.
        let is_short = words.iter().map(|w| w.1.chars().count()).sum::<usize>() <= SHORT;
        let exact = is_short.then(|| shown.exact(&pieces));
        let of = |words: &[(usize, String)]| {
            let of = |pieces: &[(f64, f64)]| Fit::of(fonts, shown, pieces, words, faces, usual, known);
            [of(&pieces), exact.as_deref().and_then(of)].into_iter().flatten().min_by(|a, b| a.error.total_cmp(&b.error))
        };
        let apart = of(words);
        // The gaps that were found may not be the ones between the words.
        let whole = (words.len() > 1 && apart.as_ref().is_none_or(|f| f.error > 0.5)).then(|| {
            let all: Vec<&str> = words.iter().map(|w| &w.1[..]).collect();
            of(&[(words[0].0, all.join(" "))])
        });
        [apart, whole.flatten()].into_iter().flatten().min_by(|a, b| a.error.total_cmp(&b.error))
    }

    fn of(
        fonts: &SystemFonts,
        shown: &Raster,
        pieces: &[(f64, f64)],
        words: &[(usize, String)],
        faces: &[Face],
        usual: f64,
        known: Option<f64>,
    ) -> Option<Fit> {
        let outlines: Vec<Outlined> = words.iter().map(|(face, w)| fonts.outline(faces[*face].id, w)).collect::<Option<_>>()?;
        let extents: Vec<Bounds> = outlines.iter().map(|o| bounds_of(o.edges().as_flattened())).collect();
        let places = find_words(pieces, &extents.iter().map(|e| e.x1 - e.x0).collect::<Vec<_>>())?;
        // The width can be measured best, unless there is hardly any.
        let wide: f64 = places.iter().map(|(a, b)| b - a).sum();
        let natural: f64 = extents.iter().map(|e| e.x1 - e.x0).sum();
        let mut size = wide / natural;
        let mut spacing = 0.0;
        // Letters that are much too low for that have space in between.
        let high = extents.iter().fold((f64::MAX, f64::MIN), |all, e| (all.0.min(e.y0), all.1.max(e.y1)));
        let by_height = shown.ink_height() / (high.1 - high.0);
        let gaps: usize = outlines.iter().map(|o| o.letters.len() - 1).sum();
        if let Some(known) = known {
            size = known;
            // Letters of a line that was stretched, but not those of one that lacks some.
            let more = (wide - natural * size) / gaps.max(1) as f64;
            if gaps > 3 && (0.02 * size..0.15 * size).contains(&more) {
                spacing = more;
            }
        } else if gaps == 0 && wide < shown.ink_height() {
            size = by_height;
        } else if size > SPACED * by_height && gaps > 0 {
            size = by_height;
            spacing = (wide - natural * size) / gaps as f64;
        }
        if !size.is_finite() || !(0.4 * usual..2.5 * usual).contains(&size) {
            return None;
        }
        let in_word = |o: &Outlined| (o.letters.len() - 1) as f64 * spacing;
        let measured = places.iter().zip(&extents).zip(&outlines);
        let starts: Vec<(f64, f64)> = measured.map(|(((a, b), e), o)| (a - e.x0 * size, b - e.x1 * size - in_word(o))).collect();
        let widths: Vec<f64> = outlines.iter().map(|o| o.width * size + in_word(o) + spacing).collect();
        let wider = |(((a, b), e), o): (((&f64, &f64), &Bounds), &Outlined)| ((b - a) - (e.x1 - e.x0) * size - in_word(o)) / size;
        let is_short = |o: &Outlined| o.letters.len() <= SHORT_WORD;
        let all = places.iter().map(|(a, b)| (a, b)).zip(&extents).zip(&outlines);
        let lacks_letters = spacing == 0.0 && all.filter(|(_, o)| is_short(o)).any(|w| wider(w) > WIDER);
        let starts = evenly_spaced(&starts, &widths, size)?;
        let mut edges: Vec<[Point; 2]> = vec![];
        for (outline, start) in outlines.iter().zip(&starts) {
            for (i, letter) in outline.letters.iter().enumerate() {
                let x = start + i as f64 * spacing;
                edges.extend(letter.iter().map(|e| e.map(|p| (x + p.0 * size, p.1 * size))));
            }
        }
        let area = bounds_of(edges.as_flattened());
        let mut own = Raster::new(shown.x0, area.y0.floor() - 2.0, shown.x0 + shown.width as f64, area.y1 + 2.0);
        own.fill(&edges);
        let ink = shown.values.iter().sum::<f32>() / own.values.iter().sum::<f32>().max(1e-6);
        own.blur();
        let (up, most) = shown.best_place(&own)?;
        // The top of the curve through the best one and those beside it.
        let (below, above) = (shown.shared(&own, up - 1), shown.shared(&own, up + 1));
        let bend = 2.0 * most - below - above;
        let beside = if bend > 0.0 { f64::from((above - below) / (2.0 * bend)).clamp(-0.5, 0.5) } else { 0.0 };
        let baseline = shown.y0 - own.y0 + up as f64 + beside;
        let own = own.moved_to(shown, up);
        let (seen, own, compared) = shown.to_compare(own, size);
        let shape = f64::from(1.0 - seen.alike(own.thickened(seen.values.iter().sum()), compared));
        let error = f64::from(1.0 - seen.alike(own, compared));
        Some(Fit { lacks_letters, size, size_by_height: by_height, spacing, baseline, words: words.to_vec(), starts, widths, places, error, shape, ink })
    }
}

#[cfg(test)]
mod tests {
    use super::{Letters, Look, Raster, Strip, Typical, continue_lines, fill_gaps, is_sign, spread};
    use crate::geom::Affine;

    const DARK: [u8; 3] = [30, 45, 65];

    /// White paper with something dark on it, around a line with letters of 20 pixels that
    /// starts in column 20 and has its baseline below row 35.
    fn strip(is_dark: impl Fn(usize, usize) -> bool) -> Strip {
        let color = |i: usize| if is_dark(i % 160, i / 160) { DARK.map(f32::from) } else { [255.0; 3] };
        Strip::new(160, (0..160 * 56).map(color).collect(), 20.0)
    }

    fn find(strip: &mut Strip, length: f64) -> Letters {
        Letters::find(strip, &Affine::new(1.0, 0.0, 0.0, -1.0, 20.0, 36.0), (0.0, length), 20.0).unwrap()
    }

    /// Like some letters "l".
    fn is_stroke(x: usize, y: usize) -> bool {
        (20..131).contains(&x) && (x - 20) % 12 < 3 && (22..36).contains(&y)
    }

    #[test]
    fn a_narrow_box_behind_white_letters_stays() {
        // One of them touches the upper edge.
        let is_white = |x: usize, y: usize| is_stroke(x, y) || (68..71).contains(&x) && (19..22).contains(&y);
        let mut strip = strip(|x, y| (14..146).contains(&x) && (19..41).contains(&y) && !is_white(x, y));
        let letters = find(&mut strip, 111.0);
        assert!(letters.has_box);
        assert!((0..strip.light.len()).all(|i| letters.own[i] == is_white(i % 160, i / 160)));
        let patch = letters.patch(&strip).0.to_pixels().unwrap();
        let is_dark = |p: &[u8]| p.iter().zip(DARK).all(|(a, b)| a.abs_diff(b) < 12);
        assert!(patch.enumerate_pixels().filter(|(.., p)| p[3] > 0).all(|(.., p)| is_dark(&p.0[..3])));
    }

    #[test]
    fn a_box_beside_letters_is_none_of_them() {
        let is_letter = |x: usize, y: usize| x < 80 && is_stroke(x, y);
        let mut strip = strip(|x, y| is_letter(x, y) || (90..148).contains(&x) && (24..36).contains(&y));
        let letters = find(&mut strip, 128.0);
        assert!(letters.has_box && strip.box_color.is_none());
        assert!((0..strip.light.len()).all(|i| letters.own[i] == is_letter(i % 160, i / 160)));
    }

    #[test]
    fn letters_that_touch_each_other_are_no_box() {
        // Like a blurred word: only some of its letters are high.
        let is_word = |x: usize, y: usize| (20..80).contains(&x) && (if x % 15 < 4 { 20 } else { 26 }..36).contains(&y);
        let mut strip = strip(is_word);
        let letters = find(&mut strip, 60.0);
        assert!(!letters.has_box);
        assert!((0..strip.light.len()).all(|i| letters.own[i] == is_word(i % 160, i / 160)));
    }

    #[test]
    fn a_word_that_was_only_read_in_part_goes_on() {
        let is_joined = |x: usize, y: usize| (20..131).contains(&x) && (28..30).contains(&y);
        let word = |length| find(&mut strip(|x, y| is_stroke(x, y) || is_joined(x, y)), length).goes_on;
        assert!(word(111.0) < 5.0 && word(60.0) > 40.0);
        let is_underlined = |x: usize, y: usize| x < 80 && is_stroke(x, y) || (20..131).contains(&x) && (36..38).contains(&y);
        assert!(find(&mut strip(is_underlined), 60.0).goes_on < 5.0);
    }

    #[test]
    fn a_long_line_stays_where_letters_touch_it() {
        // One of them goes through it, and it is a little lower at its other end.
        let is_letter = |x: usize, y: usize| x < 80 && is_stroke(x, y) || (56..59).contains(&x) && (36..41).contains(&y);
        let is_line = |x: usize, y: usize| (10..150).contains(&x) && (if x < 100 { 36..38 } else { 37..39 }).contains(&y);
        let mut strip = strip(|x, y| is_letter(x, y) || is_line(x, y));
        let letters = find(&mut strip, 60.0);
        for (i, (own, hidden)) in letters.own.iter().zip(&letters.hidden).enumerate() {
            let (x, y) = (i % 160, i / 160);
            assert_eq!(*own, is_letter(x, y) && !is_line(x, y), "{x} {y}");
            assert!(!hidden || !is_line(x, y), "{x} {y}");
        }
    }

    #[test]
    fn noise_is_measured_on_the_paper_and_not_on_blurred_letters() {
        // More than half of it is paper that is a little brighter than was thought.
        let mut values: Vec<f32> = (0..60).map(|i| -10.0 + (i % 5) as f32).chain((0..40).map(|i| 2.0 * i as f32)).collect();
        assert!(spread(&mut values) <= 2.0);
    }

    #[test]
    fn small_pictures_between_letters_can_stay() {
        let is_letter = |x: usize, y: usize| x < 80 && is_stroke(x, y);
        // One in another color, which is paler than the letters, and one that is solid.
        let is_ring = |x: usize, y: usize| {
            (94..108).contains(&x) && (22..36).contains(&y) && !((97..105).contains(&x) && (25..33).contains(&y))
        };
        let is_picture = |x: usize, y: usize| is_ring(x, y) || (114..126).contains(&x) && (23..35).contains(&y);
        let mut strip = strip(|x, y| is_letter(x, y) || is_picture(x, y));
        let ring: Vec<usize> = (0..strip.light.len()).filter(|i| is_ring(i % 160, i / 160)).collect();
        ring.iter().for_each(|i| strip.rgb[*i] = [225.0, 195.0, 60.0]);
        strip = Strip::new(160, strip.rgb, 20.0);
        let letters = find(&mut strip, 111.0);
        assert!((0..strip.light.len()).all(|i| letters.odd.contains(&i) == is_picture(i % 160, i / 160)));
        strip.leave_out(&letters.odd);
        let letters = find(&mut strip, 111.0);
        assert!(letters.odd.is_empty());
        assert!((0..strip.light.len()).all(|i| letters.own[i] == is_letter(i % 160, i / 160)));
        assert!((0..strip.light.len()).all(|i| !letters.hidden[i] || !is_picture(i % 160, i / 160)));
    }

    fn look(ink: f32, error: f64) -> Look {
        Look { face: 0, size: 10.0, size_by_height: 10.0, is_spaced: false, error, shape: error, ink, is_usual: false, usual_size: None, angle: None, color: None }
    }

    #[test]
    fn a_line_with_too_little_ink_is_not_bold() {
        // On a page where most lines are bold, and as the only line that is known.
        for ink in [0.98, 0.76] {
            let page = Typical { ink, size: 10.0, error: 0.04 };
            assert!(page.is_too_thin(&look(0.76, 0.5), &look(1.04, 0.3)));
            assert!(!page.is_too_thin(&look(0.97, 0.04), &look(1.4, 0.48)));
        }
    }

    #[test]
    fn a_line_with_more_ink_is_only_bold_if_its_letters_may_be() {
        let known = Typical { ink: 1.05, size: 10.0, error: 0.04 };
        assert!(known.is_too_thick(&look(1.37, 0.2), &look(0.99, 0.28), true));
        assert!(!known.is_too_thick(&look(1.31, 0.17), &look(1.03, 0.39), true));
        // Less is enough if it even fits better.
        let blurred = Typical { ink: 1.14, ..known };
        assert!(blurred.is_too_thick(&look(1.28, 0.046), &look(1.01, 0.029), true));
        assert!(!blurred.is_too_thick(&look(1.28, 0.046), &look(1.01, 0.08), true));
        // The letters say nothing if it is just a similar font.
        let similar = Typical { error: 0.3, ..known };
        assert!(similar.is_too_thick(&look(1.42, 0.22), &look(1.09, 0.53), true));
        assert!(!similar.is_too_thick(&look(1.1, 0.22), &look(0.85, 0.53), true));
    }

    #[test]
    fn letters_can_end_within_a_pixel() {
        let row = |values: &[f32]| Raster { x0: 10.0, y0: 0.0, width: values.len(), height: 1, values: values.to_vec() };
        let ends = |values: &[f32]| {
            let row = row(values);
            row.exact(&row.pieces())
        };
        assert_eq!(ends(&[0.0, 1.0, 1.0, 0.0]), [(11.0, 13.0)]);
        assert_eq!(ends(&[0.0, 0.5, 1.0, 0.25]), [(11.5, 13.25)]);
        assert_eq!(ends(&[1.0, 0.0, 0.5]), [(10.0, 11.0), (12.0, 13.0)], "too narrow to tell");
    }

    #[test]
    fn signs_that_stand_for_pictures_are_no_words() {
        assert!(["■", "☐", "✓", "]", "[]"].iter().all(|w| is_sign(w)));
        assert!(["▪", "•", "-", "A", "■A", "[1]"].iter().all(|w| !is_sign(w)));
    }

    #[test]
    fn stripes_of_a_photo_go_on_behind_letters() {
        let (width, height) = (160, 120);
        let stripe = |i: usize| 128.0 + 60.0 * (((i / width) as f32 - 0.2 * (i % width) as f32) / 6.0).sin();
        // A letter like "l".
        let is_gap: Vec<bool> = (0..width * height).map(|i| (70..82).contains(&(i % width)) && (20..100).contains(&(i / width))).collect();
        let mut colors: Vec<[f32; 3]> = (0..is_gap.len()).map(|i| [if is_gap[i] { 255.0 } else { stripe(i) }; 3]).collect();
        fill_gaps(&mut colors, &is_gap, width);
        continue_lines(&mut colors, &is_gap, width, 30);
        let errors: Vec<f32> = (0..is_gap.len()).filter(|i| is_gap[*i]).map(|i| (colors[i][0] - stripe(i)).abs()).collect();
        let mean = errors.iter().sum::<f32>() / errors.len() as f32;
        assert!(mean < 5.0, "{mean}");
    }
}
