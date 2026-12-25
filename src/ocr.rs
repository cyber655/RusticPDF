//! Reads the text in pictures of pages, such as scans.
//!
//! Uses two small models of Pleias-OCR (<https://huggingface.co/PleIAs/Pleias-OCR>,
//! MIT license): one finds the lines, the other reads them. The steps around them
//! follow the Python code published there, for printed Latin, Greek and Cyrillic
//! text that is upright.

use crate::document::Pdf;
use crate::edit;
use crate::geom::{Point, Quad, quad_contains};
use crate::pdfium::{Engine, View};
use crate::scene::Scene;
use anyhow::{Context, Result};
use rten::Model;
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, NdTensorView};
use std::ops::Range;

/// Pixels per inch in which pages are read.
const RESOLUTION: f64 = 200.0;
/// Larger pages, about from A1 on, are read in a lower resolution.
const MAX_PIXELS: f64 = 24e6;
/// The model for lines says something about every second pixel.
const STRIDE: f64 = 2.0;
/// Height of a line in pixels, as the model for letters expects it.
const LINE_HEIGHT: usize = 64;
/// Space around a line, as a part of its height.
const PADDING: f64 = 0.18;
/// Longer lines are left out.
const MAX_WIDTH: usize = 8192;
/// Pixels next to each other in one go of the model for letters.
const BATCH_WIDTH: usize = 8192;
/// Below this, it is more likely a part of a photo than text.
const MIN_CONFIDENCE: f32 = 0.5;

/// A gray picture, 0 is black.
pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// A line that was read. Its places are in pixels if it comes from
/// [`Reader::read`], or else in points of the page as displayed, y down.
#[derive(Debug)]
pub struct Line {
    pub words: Vec<Word>,
    /// From the top of tall letters to the bottom of letters like "g".
    pub height: f64,
    /// From 0 to 1.
    pub confidence: f32,
}

#[derive(Debug)]
pub struct Word {
    pub text: String,
    /// On the lower edge of the line.
    pub start: Point,
    /// Where the next word starts, or the line ends.
    pub end: Point,
}

pub struct Reader {
    lines: Model,
    letters: Model,
    /// What the numbers from the model for letters mean, from 2 on.
    alphabet: Vec<&'static str>,
}

impl Reader {
    pub fn load() -> Result<Reader> {
        let model = |data| Model::load_static_slice(data).context("The model for reading text cannot be loaded");
        Ok(Reader {
            lines: model(include_bytes!("../assets/ocr/lines.onnx"))?,
            letters: model(include_bytes!("../assets/ocr/letters.onnx"))?,
            alphabet: include_str!("../assets/ocr/letters.txt").lines().collect(),
        })
    }

    /// All lines of a picture, in the order in which they are read.
    pub fn read(&self, page: &Gray) -> Result<Vec<Line>> {
        let mut strips: Vec<Strip> = self.find_lines(page)?.iter().filter_map(|q| Strip::cut(page, q)).collect();
        // Similar lengths together, because all of a batch are as long as the longest.
        strips.sort_by_key(|s| s.width);
        let mut lines = vec![];
        let mut rest = &strips[..];
        while !rest.is_empty() {
            let fits = |n: usize| n <= 64 && n * rest[n - 1].width <= BATCH_WIDTH;
            let count = (1..=rest.len()).take_while(|n| fits(*n)).last().unwrap_or(1);
            let (batch, others) = rest.split_at(count);
            lines.extend(self.read_strips(batch)?);
            rest = others;
        }
        lines.retain(|l| l.confidence >= MIN_CONFIDENCE);
        Ok(sort_for_reading(lines))
    }

    /// The outlines of all lines, starting at the top left.
    fn find_lines(&self, page: &Gray) -> Result<Vec<Quad>> {
        let (w, h) = (page.width as f64, page.height as f64);
        let (canvas_w, canvas_h) = if w > h * 1.15 { (1024, 768) } else { (768, 1024) };
        let mut map = self.map_of_lines(page, canvas_w, canvas_h)?;
        let mut threshold = 0.5;
        // Small print is looked at again, enlarged.
        if let Some(height) = map.usual_height() {
            let is_tiny = height < 9.0;
            let max_side = if is_tiny || w.max(h) >= 2400.0 { 2560.0 } else { 2048.0 };
            let wanted = if is_tiny { 22.0 } else { 18.0 };
            let scale = (max_side / w.max(h)).min(wanted / height.max(1.0) * map.scale);
            if height < 12.0 && scale / map.scale > 1.15 {
                let side = |length: f64| (length * scale / 32.0).ceil() as usize * 32;
                map = self.map_of_lines(page, side(w), side(h))?;
                if is_tiny {
                    threshold = 0.6;
                }
            }
        }
        Ok(map.outlines(threshold))
    }

    fn map_of_lines(&self, page: &Gray, width: usize, height: usize) -> Result<LineMap> {
        let scale = (height as f64 / page.height as f64).min(width as f64 / page.width as f64);
        let small = page.resized(
            ((page.width as f64 * scale) as usize).max(1),
            ((page.height as f64 * scale) as usize).max(1),
        );
        let mut input = NdTensor::<f32, 4>::zeros([1, 1, height, width]);
        for (y, row) in small.pixels.chunks_exact(small.width).enumerate() {
            for (x, value) in row.iter().enumerate() {
                input[[0, 0, y, x]] = ink(f32::from(*value));
            }
        }
        let (ids, out) = (self.lines.input_ids(), self.lines.output_ids());
        let [is_text, reach] = self.lines.run_n(vec![(ids[0], input.into())], [out[0], out[1]], None)?;
        Ok(LineMap { scale, is_text: is_text.try_into()?, reach: reach.try_into()? })
    }

    fn read_strips(&self, strips: &[Strip]) -> Result<Vec<Line>> {
        let width = strips.iter().map(|s| s.width).max().unwrap_or(0).next_multiple_of(4);
        let mut input = NdTensor::<f32, 4>::zeros([strips.len(), 1, LINE_HEIGHT, width]);
        for (i, strip) in strips.iter().enumerate() {
            for (at, value) in strip.pixels.iter().enumerate() {
                input[[i, 0, at / strip.width, at % strip.width]] = ink(*value);
            }
        }
        let widths = NdTensor::from_data([strips.len()], strips.iter().map(|s| s.width as i32).collect::<Vec<_>>());
        let (ids, out) = (self.letters.input_ids(), self.letters.output_ids());
        let inputs = vec![(ids[0], input.into()), (ids[1], widths.into())];
        let [scores, lengths] = self.letters.run_n(inputs, [out[0], out[1]], None)?;
        let (scores, lengths): (NdTensor<f32, 3>, NdTensor<i32, 1>) = (scores.try_into()?, lengths.try_into()?);
        let line = |(i, strip): (usize, &Strip)| {
            let steps = (lengths[[i]].max(0) as usize).min(scores.size(1));
            self.line_from(strip, scores.slice((i, ..steps)))
        };
        Ok(strips.iter().enumerate().filter_map(line).collect())
    }

    /// Puts a line together from the scores of all letters at each step from
    /// left to right.
    fn line_from(&self, strip: &Strip, scores: NdTensorView<f32, 2>) -> Option<Line> {
        const NOTHING: usize = 0;
        const UNKNOWN: usize = 1;
        let steps = scores.size(0);
        let mut letters: Vec<Letter> = vec![];
        let mut confidence = 0.0;
        let mut before = NOTHING;
        for step in 0..steps {
            let row = scores.slice(step);
            let (best, top) = row.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
            confidence += 1.0 / row.iter().map(|v| (v - top).exp()).sum::<f32>();
            if best == before && best > UNKNOWN {
                letters.last_mut()?.steps.end = step + 1;
            } else if best > UNKNOWN {
                letters.push(Letter { text: self.alphabet.get(best - 2)?, steps: step..step + 1 });
            }
            before = best;
        }
        let words = words_of(&letters);
        if words.is_empty() {
            return None;
        }
        let place = |step: f64| strip.at(step.clamp(0.0, steps as f64) / steps as f64);
        let word = |(text, steps): (String, Range<f64>)| Word { text, start: place(steps.start), end: place(steps.end) };
        let words = words.into_iter().map(word).collect();
        Some(Line { words, height: strip.line_height, confidence: confidence / steps as f32 })
    }
}

/// The models expect 1 for black and 0 for white.
fn ink(value: f32) -> f32 {
    1.0 - value / 255.0
}

struct Letter {
    text: &'static str,
    steps: Range<usize>,
}

/// Words and the steps from their start to the start of the next one.
fn words_of(letters: &[Letter]) -> Vec<(String, Range<f64>)> {
    let is_space = |l: &Letter| l.text.trim().is_empty();
    let words: Vec<&[Letter]> = letters.split(is_space).filter(|w| !w.is_empty()).collect();
    let (Some(first), Some(last)) = (words.first().map(|w| &w[0]), words.last().and_then(|w| w.last())) else {
        return vec![];
    };
    // The model names a letter when it has seen all of it.
    let end = |l: &Letter| (l.steps.start + l.steps.end) as f64 / 2.0;
    let width = (end(last) - end(first)) / letters.len().max(2) as f64;
    let start = |i: usize| words.get(i).map_or(end(last), |w| end(&w[0]) - width);
    let text = |w: &[Letter]| w.iter().map(|l| l.text).collect();
    words.iter().enumerate().map(|(i, w)| (text(w), start(i)..start(i + 1))).collect()
}

/// Column by column, each from top to bottom.
fn sort_for_reading(mut lines: Vec<Line>) -> Vec<Line> {
    lines.sort_by(|a, b| a.middle().1.total_cmp(&b.middle().1));
    for row in lines.chunk_by_mut(|a, b| b.middle().1 - a.middle().1 < 0.4 * a.height.min(b.height)) {
        row.sort_by(|a, b| a.middle().0.total_cmp(&b.middle().0));
    }
    let mut columns: Vec<Vec<Line>> = vec![];
    for line in lines {
        match columns.iter_mut().find(|c| c.last().is_some_and(|above| line.is_below(above))) {
            Some(column) => column.push(line),
            None => columns.push(vec![line]),
        }
    }
    columns.into_iter().flatten().collect()
}

impl Line {
    fn ends(&self) -> [Point; 2] {
        [self.words[0].start, self.words[self.words.len() - 1].end]
    }

    fn middle(&self) -> Point {
        let [a, b] = self.ends();
        ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
    }

    /// In the same column, without much space in between.
    fn is_below(&self, above: &Line) -> bool {
        let ([a0, a1], [b0, b1]) = (self.ends().map(|p| p.0), above.ends().map(|p| p.0));
        let shared = a1.min(b1) - a0.max(b0);
        let gap = (self.middle().1 - above.middle().1) / self.height.max(above.height);
        shared > 0.5 * (a1 - a0).min(b1 - b0) && (0.4..4.0).contains(&gap)
    }
}

/// Where a page has lines, according to the model.
struct LineMap {
    /// From the page to the picture that the model saw.
    scale: f64,
    /// More than 0: rather yes. Only covers the core of a line.
    is_text: NdTensor<f32, 4>,
    /// How far the line goes on above and below each place.
    reach: NdTensor<f32, 4>,
}

impl LineMap {
    /// Height of most lines in the picture that the model saw.
    fn usual_height(&self) -> Option<f64> {
        let [_, _, h, w] = self.is_text.shape();
        let places = (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
        let mut heights: Vec<f32> = places
            .filter(|(x, y)| self.is_text[[0, 0, *y, *x]] > 0.0)
            .map(|(x, y)| self.reach[[0, 0, y, x]] + self.reach[[0, 1, y, x]])
            .collect();
        heights.sort_by(f32::total_cmp);
        (heights.len() > 50).then(|| f64::from(heights[heights.len() / 2]) * STRIDE)
    }

    /// Outlines of the lines on the page.
    fn outlines(&self, threshold: f64) -> Vec<Quad> {
        let limit = (threshold / (1.0 - threshold)).ln() as f32;
        let [_, _, h, w] = self.is_text.shape();
        let is_text: Vec<bool> = self.is_text.iter().map(|v| *v > limit).collect();
        let to_page = STRIDE / self.scale;
        let blobs = blobs(&is_text, w, h);
        blobs.iter().filter_map(|b| self.outline(b)).map(|q| q.map(|(x, y)| (x * to_page, y * to_page))).collect()
    }

    fn outline(&self, blob: &[(usize, usize)]) -> Option<Quad> {
        if blob.len() < 3 {
            return None;
        }
        let n = blob.len() as f64;
        let mean = |f: &dyn Fn(usize, usize) -> f64| blob.iter().map(|(x, y)| f(*x, *y)).sum::<f64>() / n;
        let x0 = blob.iter().map(|p| p.0).min()? as f64;
        let x1 = blob.iter().map(|p| p.0).max()? as f64 + 1.0;
        let (mx, my) = (mean(&|x, _| x as f64 + 0.5), mean(&|_, y| y as f64 + 0.5));
        // The line that fits best through all places.
        let spread = mean(&|x, _| (x as f64 + 0.5 - mx).powi(2));
        let slope = if x1 - x0 >= 4.0 && spread > 0.0 {
            mean(&|x, y| (x as f64 + 0.5 - mx) * (y as f64 + 0.5 - my)) / spread
        } else {
            0.0
        };
        let slope = slope.clamp(-0.6, 0.6);
        let above = mean(&|x, y| f64::from(self.reach[[0, 0, y, x]]));
        let below = mean(&|x, y| f64::from(self.reach[[0, 1, y, x]]));
        let height = (above + below) / slope.hypot(1.0);
        // Text from bottom to top is not read yet.
        if above + below >= 2.5 * (x1 - x0) / 0.4 {
            return None;
        }
        let (left, right) = (x0 - 0.15 * height.max(1.0), x1 + 0.15 * height.max(1.0));
        let y = |x: f64| my + slope * (x - mx);
        Some([(left, y(left) - above), (right, y(right) - above), (right, y(right) + below), (left, y(left) + below)])
    }
}

/// Places next to each other, also diagonally.
fn blobs(is_set: &[bool], w: usize, h: usize) -> Vec<Vec<(usize, usize)>> {
    let mut open = is_set.to_vec();
    let mut out = vec![];
    for start in 0..open.len() {
        if !std::mem::take(&mut open[start]) {
            continue;
        }
        let mut blob = vec![(start % w, start / w)];
        let mut next = 0;
        while let Some(&(x, y)) = blob.get(next) {
            next += 1;
            for y in y.saturating_sub(1)..(y + 2).min(h) {
                for x in x.saturating_sub(1)..(x + 2).min(w) {
                    if std::mem::take(&mut open[y * w + x]) {
                        blob.push((x, y));
                    }
                }
            }
        }
        out.push(blob);
    }
    out
}

/// A line cut out of a page: straight and always `LINE_HEIGHT` high.
struct Strip {
    width: usize,
    pixels: Vec<f32>,
    /// Lower edge of the line on the page, as wide as the strip.
    lower: [Point; 2],
    line_height: f64,
}

impl Strip {
    fn cut(page: &Gray, line: &Quad) -> Option<Strip> {
        let [a, b, _, d] = *line;
        let h = d.1 - a.1;
        let w = (b.0 - a.0).hypot(b.1 - a.1);
        if h < 3.0 || w < 3.0 {
            return None;
        }
        // The model was trained with more space around lines that are not straight.
        let is_straight = (b.1 - a.1).abs() <= 0.5;
        let space = PADDING * h * if is_straight { 0.5 } else { 1.0 };
        let along = ((b.0 - a.0) / w, (b.1 - a.1) / w);
        let side = 0.5 * PADDING * h;
        let corner = |p: Point, x: f64, y: f64| (p.0 + along.0 * x, p.1 + along.1 * x + y);
        let (top_left, top_right) = (corner(a, -side, -space), corner(b, side, -space));
        let full_height = h + 2.0 * space;
        let width = ((w + 2.0 * side) * LINE_HEIGHT as f64 / full_height).round() as usize;
        if !(4..=MAX_WIDTH).contains(&width) {
            return None;
        }
        let step = ((top_right.0 - top_left.0) / width as f64, (top_right.1 - top_left.1) / width as f64);
        let down = full_height / LINE_HEIGHT as f64;
        let mut pixels = Vec::with_capacity(width * LINE_HEIGHT);
        for y in 0..LINE_HEIGHT {
            for x in 0..width {
                let (x, y) = (x as f64, y as f64);
                pixels.push(page.sample(top_left.0 + x * step.0, top_left.1 + x * step.1 + y * down));
            }
        }
        Some(Strip { width, pixels, lower: [corner(d, -side, 0.0), corner(line[2], side, 0.0)], line_height: h })
    }

    /// A place on the lower edge, from 0 (left) to 1 (right).
    fn at(&self, part: f64) -> Point {
        let [a, b] = self.lower;
        (a.0 + (b.0 - a.0) * part, a.1 + (b.1 - a.1) * part)
    }
}

impl Gray {
    fn from_rgba(width: usize, height: usize, rgba: &[u8]) -> Gray {
        let gray = |[r, g, b, _]: &[u8; 4]| {
            ((u32::from(*r) * 299 + u32::from(*g) * 587 + u32::from(*b) * 114 + 500) / 1000) as u8
        };
        Gray { width, height, pixels: rgba.as_chunks::<4>().0.iter().map(gray).collect() }
    }

    /// The color between pixels. The edge goes on outside of the picture.
    fn sample(&self, x: f64, y: f64) -> f32 {
        let (x, y) = (x.clamp(0.0, self.width as f64 - 1.0), y.clamp(0.0, self.height as f64 - 1.0));
        let (left, top) = (x as usize, y as usize);
        let (right, bottom) = ((left + 1).min(self.width - 1), (top + 1).min(self.height - 1));
        let (fx, fy) = ((x - left as f64) as f32, (y - top as f64) as f32);
        let at = |x: usize, y: usize| f32::from(self.pixels[y * self.width + x]);
        let upper = at(left, top) * (1.0 - fx) + at(right, top) * fx;
        let lower = at(left, bottom) * (1.0 - fx) + at(right, bottom) * fx;
        upper * (1.0 - fy) + lower * fy
    }

    fn resized(&self, width: usize, height: usize) -> Gray {
        let columns = shares(self.width, width);
        let rows = shares(self.height, height);
        let mut wide = Vec::with_capacity(width * self.height);
        for row in self.pixels.chunks_exact(self.width) {
            wide.extend(columns.iter().map(|(from, part)| {
                part.iter().zip(&row[*from..]).map(|(share, value)| share * f32::from(*value)).sum::<f32>()
            }));
        }
        let mut pixels = Vec::with_capacity(width * height);
        for (from, part) in &rows {
            let mut sum = vec![0.0; width];
            for (share, row) in part.iter().zip(wide[from * width..].chunks_exact(width)) {
                sum.iter_mut().zip(row).for_each(|(s, v)| *s += share * v);
            }
            pixels.extend(sum.iter().map(|v| v.round() as u8));
        }
        Gray { width, height, pixels }
    }
}

/// Which old pixels a new one consists of: the first one and the share of each.
fn shares(old: usize, new: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = old as f64 / new as f64;
    let share = |i: usize| {
        if scale < 1.0 {
            // Enlarged: a mix of the two closest pixels.
            let at = ((i as f64 + 0.5) * scale - 0.5).clamp(0.0, old as f64 - 1.0);
            let from = (at as usize).min(old.saturating_sub(2));
            let second = (at - from as f64) as f32;
            return (from, if old > 1 { vec![1.0 - second, second] } else { vec![1.0] });
        }
        let (start, end) = (i as f64 * scale, ((i + 1) as f64 * scale).min(old as f64));
        let covered = |p: usize| (end.min(p as f64 + 1.0) - start.max(p as f64)) / (end - start);
        let last = (end.ceil() as usize).min(old);
        (start as usize, (start as usize..last).map(|p| covered(p) as f32).collect())
    };
    (0..new).map(share).collect()
}

/// A page that may show text in pictures. It has everything that is needed to read
/// it on another thread.
pub struct Scan {
    /// A file with nothing but this page, without the text that is real already.
    pub page: Vec<u8>,
    /// Of the picture to read, in pixels.
    size: [u32; 2],
    /// Pixels per point.
    scale: f64,
    /// Where the real text is, in points of the page as displayed, and its size.
    texts: Vec<(Quad, f64)>,
}

impl Scan {
    /// Returns nothing if the page has text but no pictures, or cannot be changed.
    /// Invisible text from an earlier recognition does not count.
    pub fn of(pdf: &Pdf, scene: &Scene) -> Option<Scan> {
        // On a page without any text, shapes can be letters, too.
        let may_show_text = scene.lines.is_empty() || scene.pictures.iter().any(|p| !p.is_patch);
        if !may_show_text || !scene.complete {
            return None;
        }
        let to_view = scene.page_box.to_view();
        let texts = scene.lines.iter().map(|l| (l.quad().map(|p| to_view.apply(p)), l.size)).collect();
        let (w, h) = scene.page_box.size();
        let scale = (RESOLUTION / 72.0).min((MAX_PIXELS / (w * h)).sqrt());
        let size = [w, h].map(|v| (v * scale).round().max(1.0) as u32);
        Some(Scan { page: edit::page_without_text(pdf, scene).ok()?, size, scale, texts })
    }

    /// Everything the page says that is not real text yet. This may take a second.
    pub fn read(&self, engine: &Engine, reader: &Reader) -> Result<Vec<Line>> {
        let Scan { page, size, scale, .. } = self;
        let (page, size) = (page.clone(), *size);
        let view = View { page_px: size.map(|v| v as f32), origin: [0.0; 2], size };
        let image = engine.run(move |p| p.render(&page, 0, view))?;
        let mut lines = reader.read(&Gray::from_rgba(size[0] as usize, size[1] as usize, &image.rgba))?;
        for line in &mut lines {
            line.height /= scale;
            for word in &mut line.words {
                word.start = (word.start.0 / scale, word.start.1 / scale);
                word.end = (word.end.0 / scale, word.end.1 / scale);
            }
        }
        lines.retain(|l| !self.has_text_at(l));
        Ok(lines)
    }

    /// Whether most of a line is real text already. Some files have that behind the
    /// picture of the page, where nobody sees it.
    fn has_text_at(&self, line: &Line) -> bool {
        let is_text = |word: &&Word| {
            let (x, bottom) = ((word.start.0 + word.end.0) / 2.0, (word.start.1 + word.end.1) / 2.0);
            let middle = (x, bottom - line.height / 2.0);
            // Much larger text is a stamp across the page.
            self.texts.iter().any(|(quad, size)| *size < 2.0 * line.height && quad_contains(quad, middle, 0.0))
        };
        2 * line.words.iter().filter(is_text).count() > line.words.len()
    }
}
