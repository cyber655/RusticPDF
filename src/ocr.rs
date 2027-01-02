//! Reads the text in pictures of pages, such as scans.
//!
//! Uses two small models of Pleias-OCR (<https://huggingface.co/PleIAs/Pleias-OCR>,
//! MIT license): one finds the lines, the other reads them. The steps around them
//! follow the Python code published there, for printed Latin, Greek and Cyrillic
//! text. The models only know upright text, so pages that lie on their side or upside
//! down are turned for them. Nobody else gets to see that. Words that are not clear can
//! be read once more by a slower model, see `again`.

mod again;

use crate::document::Pdf;
use crate::edit;
use crate::geom::{Point, Quad, quad_contains};
use crate::pdfium::{Engine, View};
use crate::scene::Scene;
use again::SecondReader;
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
/// Light letters are at least that much brighter than what is behind them, up to 255.
const LIGHT_LETTERS: f32 = 30.0;
/// Below this, it is more likely a part of a photo than text.
const MIN_CONFIDENCE: f32 = 0.5;
/// Small signs behind a word are left out if it is at least that likely that there is nothing.
/// Real ones are mostly below 0.1, and those that are none between 0.2 and 0.5.
const MAYBE_NOTHING: f32 = 0.2;
const SMALL_SIGNS: &str = ".,:;-_";
/// Signs that say as much as letters do. One of them can be all that tells the price of something.
const TELLING_SIGNS: &str = "€$£¥%§&#@";
/// So many of these next to each other are a line to write on, or one that divides the page.
const RULE_SIGNS: &str = "_-–—=*~";
const UNDERSCORES: usize = 2;
const MANY_SIGNS: usize = 4;
/// A letter alone in its line has to be that certain. The model also sees some in signatures
/// and drawings, but then it is mostly less sure than 0.7.
const SURE_ALONE: f32 = 0.8;
/// About how wide such a letter is, as a part of [`LINE_HEIGHT`].
const LETTER_WIDTH: f64 = 0.4;
/// How high digits and what is below them are, as parts of the height of their line.
const DIGITS: f64 = 0.67;
const BELOW: f64 = 0.2;
/// So many clear letters are enough to know that a page is upright, if there are not
/// many unclear ones: they are at least this part of all. The model is quite sure of what
/// it reads upside down, too: up to 0.85 there, but mostly more than 0.9 in upright text.
const MANY_LETTERS: f64 = 50.0;
const MOSTLY_CLEAR: f64 = 0.87;
/// Fewer can be seen in any picture, however it is turned.
const SOME_LETTERS: f64 = 10.0;
/// A page is only turned if that many times more letters are clear then.
const CLEARLY_MORE: f64 = 1.5;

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
    /// From 0 to 1, on average.
    pub confidence: f32,
}

#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    /// On the lower edge of the line.
    pub start: Point,
    /// Where the next word starts, or the line ends.
    pub end: Point,
    /// That of its least certain letter or digit, from 0 to 1.
    certainty: f32,
}

pub struct Reader {
    lines: Model,
    letters: Model,
    /// What the numbers from the model for letters mean, from 2 on.
    alphabet: Vec<&'static str>,
    /// For unclear words, if they are to be read again.
    second: Option<SecondReader>,
}

impl Reader {
    pub fn load() -> Result<Reader> {
        let model = |data| Model::load_static_slice(data).context("The model for reading text cannot be loaded");
        Ok(Reader {
            lines: model(include_bytes!("../assets/ocr/lines.onnx"))?,
            letters: model(include_bytes!("../assets/ocr/letters.onnx"))?,
            alphabet: include_str!("../assets/ocr/letters.txt").lines().collect(),
            second: None,
        })
    }

    /// Reads words again that have a letter less certain than `limit`, from 0 to 1. The
    /// higher it is, the longer it takes.
    pub fn reading_again_below(self, limit: f32) -> Result<Reader> {
        let second = Some(SecondReader::load(limit, &self.alphabet)?);
        Ok(Reader { second, ..self })
    }

    /// All lines of a picture, in the order in which they are read. It can also lie on
    /// its side or be upside down, and then the lines do so, too.
    pub fn read(&self, page: &Gray) -> Result<Vec<Line>> {
        let (quarters, mut lines) = self.read_any_way_up(page)?;
        let turned = (quarters != 0 && self.second.is_some()).then(|| page.turned(quarters));
        let upright = turned.as_ref().unwrap_or(page);
        let mut is_kept = vec![];
        for line in &lines {
            is_kept.push(!line.is_doubtful_letter() || self.second.as_ref().map_or(Ok(false), |s| s.confirms(upright, line))?);
        }
        let mut is_kept = is_kept.into_iter();
        lines.retain(|_| is_kept.next() == Some(true));
        if let Some(second) = &self.second {
            second.correct(upright, &mut lines)?;
        }
        replace_wrong_long_s(&mut lines);
        // Two zeros of an old font touch each other.
        for word in lines.iter_mut().flat_map(|l| &mut l.words).filter(|w| w.text.chars().any(|c| c.is_ascii_digit())) {
            word.text = word.text.replace('∞', "00");
        }
        let size = (page.width as f64, page.height as f64);
        for word in lines.iter_mut().flat_map(|l| &mut l.words) {
            word.start = before_turn(quarters, size, word.start);
            word.end = before_turn(quarters, size, word.end);
        }
        Ok(lines)
    }

    /// By how many quarters a page has to be turned to the right to be upright, and its
    /// lines then.
    fn read_any_way_up(&self, page: &Gray) -> Result<(usize, Vec<Line>)> {
        let mut best = (0, self.read_upright(page)?);
        if is_clear(&best.1) {
            return Ok(best);
        }
        let mut most = (CLEARLY_MORE * clear_letters(&best.1)).max(SOME_LETTERS);
        // Scans are rarely upside down, so that comes last.
        for quarters in [1, 3, 2] {
            let lines = self.read_upright(&page.turned(quarters))?;
            let clear = clear_letters(&lines);
            if clear < most {
                continue;
            }
            let is_done = is_clear(&lines);
            (best, most) = ((quarters, lines), clear);
            if is_done {
                break;
            }
        }
        Ok(best)
    }

    fn read_upright(&self, page: &Gray) -> Result<Vec<Line>> {
        let strips: Vec<Strip> = self.find_lines(page)?.iter().filter_map(|q| Strip::cut(page, q)).collect();
        let mut lines = self.read_all(&strips)?;
        // A small number above the baseline is a line of its own: it has another size, and is
        // too small to be read next to the others.
        let divided = strips.iter().enumerate().filter_map(|(i, s)| Some((i, s.raised_start()?)));
        let (numbers, parts): (Vec<usize>, Vec<[Quad; 2]>) = divided.unzip();
        let parts: Vec<Strip> = parts.as_flattened().iter().map(|q| Strip::cut(page, q)).collect::<Option<_>>().unwrap_or_default();
        let mut parts = self.read_all(&parts)?.into_iter();
        for i in numbers {
            if let (Some(Some(number)), Some(Some(rest))) = (parts.next(), parts.next())
                && number.is_clear_number()
                && !lines[i].as_ref().is_some_and(|whole| whole.starts_with_digits_of(&number, &rest))
            {
                lines[i] = Some(rest);
                lines.push(Some(number));
            }
        }
        let lines = lines.into_iter().flatten().filter(|l| l.confidence >= MIN_CONFIDENCE).collect();
        Ok(sort_for_reading(divided_at_columns(lines)))
    }

    /// What each of the strips says.
    fn read_all(&self, strips: &[Strip]) -> Result<Vec<Option<Line>>> {
        let mut out: Vec<Option<Line>> = strips.iter().map(|_| None).collect();
        // Similar lengths together, because all of a batch are as long as the longest.
        let mut order: Vec<usize> = (0..strips.len()).collect();
        order.sort_by_key(|i| strips[*i].width);
        let mut rest = &order[..];
        while !rest.is_empty() {
            let fits = |n: usize| n <= 64 && n * strips[rest[n - 1]].width <= BATCH_WIDTH;
            let count = (1..=rest.len()).take_while(|n| fits(*n)).last().unwrap_or(1);
            let (batch, others) = rest.split_at(count);
            let lines = self.read_strips(&batch.iter().map(|i| &strips[*i]).collect::<Vec<_>>())?;
            batch.iter().zip(lines).for_each(|(i, line)| out[*i] = line);
            rest = others;
        }
        Ok(out)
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

    fn read_strips(&self, strips: &[&Strip]) -> Result<Vec<Option<Line>>> {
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
        let line = |(i, strip): (usize, &&Strip)| {
            let steps = (lengths[[i]].max(0) as usize).min(scores.size(1));
            self.line_from(strip, scores.slice((i, ..steps)))
        };
        Ok(strips.iter().enumerate().map(line).collect())
    }

    /// Puts a line together from the scores of all letters at each step from
    /// left to right.
    fn line_from(&self, strip: &Strip, scores: NdTensorView<f32, 2>) -> Option<Line> {
        // The first two numbers stand for no letter and for an unknown one.
        let letter = |number: usize| self.alphabet.get(number.checked_sub(2)?).copied();
        let steps = scores.size(0) as f64;
        let (letters, confidence) = letters_in(scores, letter)?;
        let mut letters = without_rules(without_doubtful_signs(letters));
        // A line to write on that starts behind the text looks like a full stop there.
        let is_text = |l: &Letter| !l.text.trim().is_empty();
        if strip.has_line_behind()
            && let Some(last) = letters.iter().rposition(is_text)
            && SMALL_SIGNS.contains(letters[last].text)
            && letters[..last].iter().any(is_text)
        {
            letters.truncate(last);
        }
        let words = words_of(&letters, LETTER_WIDTH * LINE_HEIGHT as f64 * steps / strip.width as f64);
        if words.is_empty() {
            return None;
        }
        let place = |step: f64| strip.at(step.clamp(0.0, steps) / steps);
        let word = |(letters, steps): (&[Letter], Range<f64>)| Word {
            text: letters.iter().map(|l| l.text).collect(),
            start: place(steps.start),
            end: place(steps.end),
            certainty: certainty_of(letters),
        };
        let mut words: Vec<Word> = words.into_iter().map(word).collect();
        // A full stop alone in front of other words belongs to a letter that was not seen.
        if words.len() > 1 && words[0].text.chars().all(|c| ".,:;".contains(c)) {
            words[0].certainty = 0.0;
        }
        Some(Line { words, height: strip.line_height, confidence })
    }
}

/// The letters that a model saw from left to right, and how certain it was on average.
/// `letter` tells what its numbers mean, and nothing for those that are no letter. The
/// first one always is none.
fn letters_in(scores: NdTensorView<f32, 2>, letter: impl Fn(usize) -> Option<&'static str>) -> Option<(Vec<Letter>, f32)> {
    let steps = scores.size(0);
    let mut letters: Vec<Letter> = vec![];
    let mut confidence = 0.0;
    let mut before = None;
    for step in 0..steps {
        let row = scores.slice(step);
        let (best, top) = row.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
        let certainty = 1.0 / row.iter().map(|v| (v - top).exp()).sum::<f32>();
        let nothing = (row[[0]] - top).exp() * certainty;
        confidence += certainty;
        if let Some(text) = letter(best) {
            if before == Some(best) {
                let last = letters.last_mut()?;
                last.steps.end = step + 1;
                last.certainty = last.certainty.max(certainty);
                last.nothing = last.nothing.min(nothing);
            } else {
                letters.push(Letter { text, steps: step..step + 1, certainty, nothing });
            }
        }
        before = Some(best);
    }
    Some((letters, confidence / steps as f32))
}

/// The models expect 1 for black and 0 for white.
fn ink(value: f32) -> f32 {
    1.0 - value / 255.0
}

/// In a text that is not old, "ſ" is an "f" that was misread. An old one hardly has any "s" in
/// front of another letter.
fn replace_wrong_long_s(lines: &mut [Line]) {
    let count = |is_meant: fn(&[char]) -> bool| {
        let in_word = |w: &Word| w.text.chars().collect::<Vec<_>>().windows(2).filter(|w| is_meant(w)).count();
        lines.iter().flat_map(|l| &l.words).map(in_word).sum::<usize>()
    };
    let (long, short) = (count(|w| w[0] == 'ſ'), count(|w| w[0] == 's' && w[1].is_alphabetic()));
    if long <= short {
        lines.iter_mut().flat_map(|l| &mut l.words).for_each(|w| w.text = w.text.replace('ſ', "f"));
    }
}

/// How many letters were read. The less certain they are, the less they count: in a
/// page that is not upright, the model also sees letters, but it is rarely sure.
fn clear_letters(lines: &[Line]) -> f64 {
    let certainty = |l: &Line| (2.0 * f64::from(l.confidence) - 1.0).max(0.0).powi(2);
    lines.iter().map(|l| l.letters() * certainty(l)).sum()
}

/// Whether there is no doubt that these lines were upright.
fn is_clear(lines: &[Line]) -> bool {
    let all: f64 = lines.iter().map(Line::letters).sum();
    clear_letters(lines) >= MANY_LETTERS.max(MOSTLY_CLEAR * all)
}

/// Where a place was before a picture of this size was turned to the right by some
/// quarters.
fn before_turn(quarters: usize, (width, height): (f64, f64), (x, y): Point) -> Point {
    match quarters {
        1 => (y, height - x),
        2 => (width - x, height - y),
        3 => (width - y, x),
        _ => (x, y),
    }
}

struct Letter {
    text: &'static str,
    steps: Range<usize>,
    /// From 0 to 1, where it is seen best.
    certainty: f32,
    /// How likely there is no letter at all, in the same way.
    nothing: f32,
}

/// Leave out small signs behind words that may just as well be nothing. The model often
/// sees some at the end of a line, above all in a gray row of a table.
fn without_doubtful_signs(letters: Vec<Letter>) -> Vec<Letter> {
    let is_space = |l: Option<&Letter>| l.is_none_or(|l| l.text.trim().is_empty());
    let is_kept = |i: usize| {
        let is_behind_word = i > 0 && !is_space(letters.get(i - 1)) && is_space(letters.get(i + 1));
        !is_behind_word || !SMALL_SIGNS.contains(letters[i].text) || letters[i].nothing < MAYBE_NOTHING
    };
    let is_kept: Vec<bool> = (0..letters.len()).map(is_kept).collect();
    letters.into_iter().zip(is_kept).filter(|(_, is_kept)| *is_kept).map(|(l, _)| l).collect()
}

fn is_telling(c: char) -> bool {
    c.is_alphanumeric() || TELLING_SIGNS.contains(c)
}

/// Make spaces of lines that were read as signs. They stay in the picture.
fn without_rules(mut letters: Vec<Letter>) -> Vec<Letter> {
    for signs in letters.chunk_by_mut(|a, b| RULE_SIGNS.contains(a.text) && RULE_SIGNS.contains(b.text)) {
        let least = if signs.iter().all(|l| l.text == "_") { UNDERSCORES } else { MANY_SIGNS };
        if signs.len() >= least && RULE_SIGNS.contains(signs[0].text) {
            signs.iter_mut().for_each(|l| l.text = " ");
        }
    }
    letters
}

/// How certain the least certain letter or digit is. Other signs do not count: the model is
/// often not sure whether it sees "’" or "'", or what a small box is.
fn certainty_of(letters: &[Letter]) -> f32 {
    let counts = |l: &&Letter| l.text.chars().any(is_telling);
    letters.iter().filter(counts).map(|l| l.certainty).fold(1.0, f32::min)
}

/// Words and the steps from their start to the start of the next one. If there is only one
/// letter, its width cannot be measured, and it is `usual`.
fn words_of(letters: &[Letter], usual: f64) -> Vec<(&[Letter], Range<f64>)> {
    let is_space = |l: &Letter| l.text.trim().is_empty();
    let words: Vec<&[Letter]> = letters.split(is_space).filter(|w| !w.is_empty()).collect();
    let (Some(first), Some(last)) = (words.first().map(|w| &w[0]), words.last().and_then(|w| w.last())) else {
        return vec![];
    };
    // The model names a letter when it has seen all of it.
    let end = |l: &Letter| (l.steps.start + l.steps.end) as f64 / 2.0;
    let width = (end(last) - end(first)) / letters.len().max(2) as f64;
    let width = if width > 0.0 { width } else { usual };
    let start = |i: usize| words.get(i).map_or(end(last), |w| end(&w[0]) - width);
    words.iter().enumerate().map(|(i, w)| (*w, start(i)..start(i + 1))).collect()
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

/// Cells of a table can be so close to each other that they were read as one line. The
/// lines above and below show where the next column starts.
fn divided_at_columns(lines: Vec<Line>) -> Vec<Line> {
    let start = |l: &Line| l.words[0].start;
    let is_beside = |a: &Line, b: &Line| (start(a).1 - start(b).1).abs() < 0.5 * a.height.min(b.height);
    // Only what has text in front of it is in a column of a table.
    let has_text_before = |l: &&Line| lines.iter().any(|o| is_beside(o, l) && start(o).0 < start(l).0 - l.height);
    let cells: Vec<(Point, f64)> = lines.iter().filter(has_text_before).map(|l| (start(l), l.height)).collect();
    let starts_column = |line: &Line, (x, y): Point| {
        let is_near = |((cell_x, cell_y), height): &(Point, f64), down: f64| {
            let is_alike = (height / line.height - 1.0).abs() < 0.5;
            let distance = (cell_y - y) * down / line.height;
            is_alike && (cell_x - x).abs() < 0.25 * line.height && (0.5..6.0).contains(&distance)
        };
        // A title above two columns has nothing like that on one of its sides.
        [1.0, -1.0].iter().all(|down| cells.iter().any(|cell| is_near(cell, *down)))
    };
    let places = |line: &Line| (1..line.words.len()).filter(|i| starts_column(line, line.words[*i].start)).collect::<Vec<_>>();
    let all: Vec<Vec<usize>> = lines.iter().map(places).collect();
    let mut out = vec![];
    for (mut line, places) in lines.into_iter().zip(all) {
        for at in places.into_iter().rev() {
            out.push(Line { words: line.words.split_off(at), ..line });
        }
        out.push(line);
    }
    out
}

impl Line {
    fn letters(&self) -> f64 {
        self.words.iter().map(|w| w.text.chars().count()).sum::<usize>() as f64
    }

    /// Whether this is a single letter that may as well be a part of a drawing.
    fn is_doubtful_letter(&self) -> bool {
        let [word] = &self.words[..] else { return false };
        let mut letters = word.text.chars();
        let (first, others) = (letters.next(), letters.next());
        others.is_none() && (word.certainty < SURE_ALONE || !first.is_some_and(char::is_alphanumeric))
    }

    /// Whether this is a number of a line or a footnote, without any doubt.
    fn is_clear_number(&self) -> bool {
        let [word] = &self.words[..] else { return false };
        let digits = word.text.trim_end_matches(')');
        (1..=3).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) && word.certainty >= SURE_ALONE
    }

    /// Whether this line has a single number where two parts of it have one each. Then a
    /// pale digit only looks as if it was above the baseline.
    fn starts_with_digits_of(&self, number: &Line, rest: &Line) -> bool {
        let [first, number, next] = [self, number, rest].map(|l| &l.words[0].text);
        next.starts_with(|c: char| c.is_ascii_digit()) && *first == format!("{number}{next}")
    }

    fn ends(&self) -> [Point; 2] {
        [self.words[0].start, self.words[self.words.len() - 1].end]
    }

    /// The place on the lower edge of an upright line, also in front of it and behind.
    fn lower_edge(&self, x: f64) -> Point {
        let [a, b] = self.ends();
        (x, a.1 + (b.1 - a.1) / (b.0 - a.0) * (x - a.0))
    }

    /// The direction from the lower edge to the upper one, with y down.
    fn up(&self) -> Point {
        let [a, b] = self.ends();
        let length = (b.0 - a.0).hypot(b.1 - a.1).max(1e-9);
        ((b.1 - a.1) / length, (a.0 - b.0) / length)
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
        // Text from bottom to top can only be read when the page is turned.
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
    /// Upper edge of the strip and lower edge of the line on the page, as wide as the strip.
    upper: [Point; 2],
    lower: [Point; 2],
    line_height: f64,
}

/// Make the paper of a line white, also in a gray row of a table, and light letters on
/// something darker dark. Otherwise, the model often takes what is behind the last letter
/// for a full stop or a colon.
fn whiten(pixels: &mut [f32]) {
    let mut sorted = pixels.to_vec();
    sorted.sort_unstable_by(f32::total_cmp);
    let few = sorted.len() / 50;
    let (dark, paper, bright) = (sorted[few], sorted[sorted.len() / 2], sorted[sorted.len() - 1 - few]);
    if paper - dark > bright - paper {
        pixels.iter_mut().for_each(|v| *v = (*v * 255.0 / paper).min(255.0));
    } else if bright - paper > LIGHT_LETTERS {
        // Such letters are often on a photo, which is not the same everywhere.
        let paper = paper + 0.2 * (bright - paper);
        pixels.iter_mut().for_each(|v| *v = ((255.0 - *v) * 255.0 / (255.0 - paper)).min(255.0));
    }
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
        whiten(&mut pixels);
        let (upper, lower) = ([top_left, top_right], [corner(d, -side, 0.0), corner(line[2], side, 0.0)]);
        Some(Strip { width, pixels, upper, lower, line_height: h })
    }

    /// If the line starts with something small that ends above the baseline, with some space
    /// behind it, the outlines of this and of the rest.
    fn raised_start(&self) -> Option<[Quad; 2]> {
        // Pixels of the strip for one of the page, and where the line is in the strip.
        let enlarged = self.width as f64 / (self.upper[1].0 - self.upper[0].0).hypot(self.upper[1].1 - self.upper[0].1);
        let height = self.line_height * enlarged;
        let bottom = (self.lower[0].1 - self.upper[0].1) * enlarged;
        let rows = (bottom - height).max(0.0) as usize..(bottom.ceil() as usize).min(LINE_HEIGHT);
        // Columns with ink next to each other, and the rows they have it in.
        let mut pieces: Vec<(Range<usize>, Range<usize>)> = vec![];
        for x in 0..self.width {
            let is_ink = |y: &usize| self.pixels[y * self.width + x] < 128.0;
            let (Some(top), Some(last)) = (rows.clone().find(is_ink), rows.clone().rev().find(is_ink)) else { continue };
            match pieces.last_mut().filter(|(columns, _)| columns.end == x) {
                Some((columns, rows)) => (*columns, *rows) = (columns.start..x + 1, rows.start.min(top)..rows.end.max(last + 1)),
                None => pieces.push((x..x + 1, top..last + 1)),
            }
        }
        let gap = |i: usize| (pieces[i].0.start - pieces[i - 1].0.end) as f64;
        let count = (1..pieces.len()).find(|i| gap(*i) > 0.2 * height)?;
        let (start, rest) = pieces.split_at(count);
        let (left, right) = (start[0].0.start as f64, start[count - 1].0.end as f64);
        let top = start.iter().map(|p| p.1.start).min()? as f64;
        let end = start.iter().map(|p| p.1.end).max()? as f64;
        let mut ends: Vec<usize> = rest.iter().map(|p| p.1.end).collect();
        ends.sort_unstable();
        let baseline = ends[ends.len() / 2] as f64;
        let is_small = (0.25..0.6).contains(&((end - top) / height)) && right - left < 1.3 * height;
        if !is_small || baseline - end < 0.12 * height {
            return None;
        }
        let place = |x: f64, y: f64| {
            let part = x / self.width as f64;
            let [a, b] = self.upper;
            (a.0 + (b.0 - a.0) * part, a.1 + (b.1 - a.1) * part + y / enlarged)
        };
        let outline = |x0: f64, x1: f64, y0: f64, y1: f64| [place(x0, y0), place(x1, y0), place(x1, y1), place(x0, y1)];
        let own = (end - top) / DIGITS;
        let lower = end + BELOW * own;
        let next = rest[0].0.start as f64;
        let from = next - (0.15 * height).min((next - right) / 2.0);
        Some([
            outline(left - 0.15 * own, right + 0.15 * own, lower - own, lower),
            outline(from, self.width as f64, bottom - height, bottom),
        ])
    }

    /// Whether a thin line near the baseline starts at the end of the text. If it is under all of
    /// the text, it is not what looks like a sign there.
    fn has_line_behind(&self) -> bool {
        let has_ink = |x: usize, y: &usize| self.pixels[y * self.width + x] < 128.0;
        let last = self.width - 1;
        let (Some(top), Some(bottom)) = ((0..LINE_HEIGHT).find(|y| has_ink(last, y)), (0..LINE_HEIGHT).rfind(|y| has_ink(last, y))) else {
            return false;
        };
        let rows = top.saturating_sub(2)..(bottom + 3).min(LINE_HEIGHT);
        let length = (0..self.width).rev().take_while(|x| rows.clone().any(|y| has_ink(*x, &y))).count();
        top > LINE_HEIGHT / 2 && bottom - top < LINE_HEIGHT / 5 && (LINE_HEIGHT / 8..LINE_HEIGHT).contains(&length)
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

    /// Turned to the right by some quarters.
    fn turned(&self, quarters: usize) -> Gray {
        let size = (self.width as f64, self.height as f64);
        let (width, height) = match quarters {
            1 | 3 => (self.height, self.width),
            _ => (self.width, self.height),
        };
        let pixel = |i: usize| {
            let middle = ((i % width) as f64 + 0.5, (i / width) as f64 + 0.5);
            let (x, y) = before_turn(quarters, size, middle);
            self.pixels[y as usize * self.width + x as usize]
        };
        Gray { width, height, pixels: (0..width * height).map(pixel).collect() }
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

    /// Everything the page says that is not real text yet. This may take a second, or
    /// some more if the page is not upright.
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
        let (up, half) = (line.up(), line.height / 2.0);
        let is_text = |word: &&Word| {
            let (x, y) = ((word.start.0 + word.end.0) / 2.0, (word.start.1 + word.end.1) / 2.0);
            let middle = (x + up.0 * half, y + up.1 * half);
            // Much larger text is a stamp across the page.
            self.texts.iter().any(|(quad, size)| *size < 2.0 * line.height && quad_contains(quad, middle, 0.0))
        };
        2 * line.words.iter().filter(is_text).count() > line.words.len()
    }
}

#[cfg(test)]
mod tests {
    use super::{Gray, Letter, Line, Strip, Word, certainty_of, divided_at_columns, sort_for_reading, whiten, without_doubtful_signs, words_of};

    #[test]
    fn only_unclear_letters_and_digits_make_a_word_unclear() {
        let word = |letters: &[(&'static str, f32)]| {
            let letters: Vec<Letter> = letters.iter().map(|(text, certainty)| Letter { text, steps: 0..1, certainty: *certainty, nothing: 0.0 }).collect();
            certainty_of(&letters)
        };
        assert_eq!(word(&[("C", 0.9), ("O", 0.6), ("0", 0.7)]), 0.6);
        assert_eq!(word(&[("r", 0.9), ("’", 0.3), ("s", 1.0)]), 0.9);
        assert_eq!(word(&[("■", 0.4)]), 1.0);
    }

    #[test]
    fn small_signs_that_may_be_nothing_are_left_out() {
        let read = |letters: &[(&'static str, f32)]| -> String {
            let letter = |(text, nothing): &(&'static str, f32)| Letter { text, steps: 0..1, certainty: 0.5, nothing: *nothing };
            without_doubtful_signs(letters.iter().map(letter).collect()).iter().map(|l| l.text).collect()
        };
        assert_eq!(read(&[(".", 0.0), ("C", 0.0), ("O", 0.0), (":", 0.4)]), ".CO");
        assert_eq!(read(&[("C", 0.0), (":", 0.4), (" ", 0.0), ("F", 0.0), (".", 0.1)]), "C F.");
        assert_eq!(read(&[("a", 0.0), (".", 0.4), ("b", 0.0), (" ", 0.0), ("-", 0.4)]), "a.b -", "not behind a word");
        assert_eq!(read(&[("%", 0.0), (")", 0.4)]), "%)");
    }

    #[test]
    fn a_letter_alone_in_its_line_has_a_width() {
        let letter = |text, step| Letter { text, steps: step..step + 1, certainty: 1.0, nothing: 0.0 };
        let places = |letters: &[Letter]| words_of(letters, 6.0).into_iter().map(|(_, steps)| steps).collect::<Vec<_>>();
        assert_eq!(places(&[letter("M", 8)]), [2.5..8.5]);
        assert_eq!(places(&[letter("M", 8), letter(" ", 12)]), [2.5..8.5]);
        assert_eq!(places(&[letter("a", 8), letter("b", 12)]), [6.5..12.5]);
    }

    #[test]
    fn a_letter_alone_in_its_line_has_to_be_clear() {
        let is_doubtful = |words: &[(&str, f32)]| {
            let word = |(text, certainty): &(&str, f32)| Word { text: (*text).into(), start: (0.0, 0.0), end: (9.0, 0.0), certainty: *certainty };
            Line { words: words.iter().map(word).collect(), height: 10.0, confidence: 1.0 }.is_doubtful_letter()
        };
        assert!(is_doubtful(&[("A", 0.6)]) && is_doubtful(&[("—", 1.0)]));
        assert!(!is_doubtful(&[("M", 0.97)]) && !is_doubtful(&[("7", 0.99)]));
        assert!(!is_doubtful(&[("co", 0.5)]) && !is_doubtful(&[("A", 0.6), ("B", 0.6)]));
    }

    #[test]
    fn a_small_raised_number_is_a_line_of_its_own() {
        // Something small in front of large letters with their baseline in row 40.
        let start = |rows: std::ops::Range<usize>, gap: usize| {
            let is_dark = |x: usize, y: usize| {
                (20..34).contains(&x) && rows.contains(&y) || x >= 34 + gap && x < 180 && x % 14 < 10 && (18..40).contains(&y)
            };
            let pixels = (0..200 * 60).map(|i| if is_dark(i % 200, i / 200) { 0 } else { 255 }).collect();
            let page = Gray { width: 200, height: 60, pixels };
            Strip::cut(&page, &[(15.0, 14.0), (185.0, 14.0), (185.0, 46.0), (15.0, 46.0)]).unwrap().raised_start()
        };
        let [number, rest] = start(16..30, 14).unwrap();
        assert!(number[0].0 < 20.0 && (34.0..41.0).contains(&number[1].0), "{number:?}");
        assert!(number[0].1 < 16.0 && (30.0..36.0).contains(&number[2].1), "{number:?}");
        assert!((34.0..56.0).contains(&rest[0].0) && rest[1].0 > 180.0, "{rest:?}");
        assert!((rest[0].1 - 14.0).abs() < 1.0 && (rest[2].1 - 46.0).abs() < 1.0, "{rest:?}");
        assert!(start(18..40, 14).is_none(), "a normal letter");
        assert!(start(16..21, 14).is_none(), "a quotation mark");
        assert!(start(16..30, 3).is_none(), "a part of the word");
    }

    #[test]
    fn only_clear_numbers_are_taken_out_of_a_line() {
        let is_number = |text: &str, certainty| {
            let word = Word { text: text.into(), start: (0.0, 0.0), end: (9.0, 0.0), certainty };
            Line { words: vec![word], height: 10.0, confidence: 1.0 }.is_clear_number()
        };
        assert!(is_number("8", 0.9) && is_number("12", 0.9) && is_number("3)", 0.9));
        assert!(!is_number("8", 0.5) && !is_number("•", 1.0) && !is_number(")", 1.0) && !is_number("3⁰", 1.0) && !is_number("2025", 1.0));
    }

    #[test]
    fn cells_that_touch_are_divided_where_the_next_column_starts() {
        let line = |y: f64, words: &[(f64, &str)]| {
            let word = |(x, text): &(f64, &str)| Word { text: (*text).into(), start: (*x, y), end: (x + 30.0, y), certainty: 1.0 };
            Line { words: words.iter().map(word).collect(), height: 10.0, confidence: 1.0 }
        };
        let texts = |lines: Vec<Line>| -> Vec<String> {
            let text = |l: &Line| l.words.iter().map(|w| &w.text[..]).collect::<Vec<_>>().join(" ");
            sort_for_reading(divided_at_columns(lines)).iter().map(text).collect()
        };
        let touching: &[(f64, &str)] = &[(0.0, "jane@example.com"), (101.0, "Sales"), (135.0, "North")];
        let table = vec![line(0.0, &[(0.0, "Mail")]), line(0.0, &[(100.0, "Team")]), line(15.0, touching), line(30.0, &[(0.0, "m")]), line(30.0, &[(100.0, "East")])];
        assert_eq!(texts(table), ["Mail", "jane@example.com", "m", "Team", "Sales North", "East"]);
        // A title above two columns.
        let columns = vec![line(0.0, touching), line(15.0, &[(0.0, "One")]), line(15.0, &[(100.0, "Two")]), line(30.0, &[(0.0, "a")]), line(30.0, &[(100.0, "b")])];
        assert!(texts(columns).contains(&"jane@example.com Sales North".into()));
    }

    #[test]
    fn a_number_is_not_divided() {
        let line = |text: &str| {
            let word = |text: &str| Word { text: text.into(), start: (0.0, 0.0), end: (9.0, 0.0), certainty: 1.0 };
            Line { words: text.split(' ').map(word).collect(), height: 10.0, confidence: 1.0 }
        };
        let is_one = |whole, number, rest| line(whole).starts_with_digits_of(&line(number), &line(rest));
        assert!(is_one("73", "7", "3") && is_one("15.3 %", "1", "5.3 %"));
        assert!(!is_one("3⁰ IBAN", "30", "IBAN") && !is_one("8Name", "8", "Name") && !is_one("12 2025", "12", "2025"));
    }

    #[test]
    fn pictures_are_turned_to_the_right() {
        let page = Gray { width: 3, height: 2, pixels: vec![1, 2, 3, 4, 5, 6] };
        let turned = |quarters: usize| {
            let Gray { width, height, pixels } = page.turned(quarters);
            (width, height, pixels)
        };
        assert_eq!(turned(1), (2, 3, vec![4, 1, 5, 2, 6, 3]));
        assert_eq!(turned(2), (3, 2, vec![6, 5, 4, 3, 2, 1]));
        assert_eq!(turned(3), (2, 3, vec![3, 6, 2, 5, 1, 4]));
    }

    #[test]
    fn paper_becomes_white_and_light_letters_dark() {
        // Each fifth pixel is ink.
        let line = |paper: f32, ink: f32| (0..200).map(|i| if i % 5 == 0 { ink } else { paper }).collect::<Vec<f32>>();
        let mut gray = line(204.0, 40.0);
        whiten(&mut gray);
        assert_eq!(gray, line(255.0, 50.0));
        let mut white_on_blue = line(150.0, 255.0);
        whiten(&mut white_on_blue);
        assert_eq!(white_on_blue, line(255.0, 0.0));
        let mut brighter_part_of_a_photo = [line(150.0, 255.0), vec![170.0; 50]].concat();
        whiten(&mut brighter_part_of_a_photo);
        assert_eq!(brighter_part_of_a_photo, [line(255.0, 0.0), vec![255.0; 50]].concat());
        let mut almost_empty = [vec![250.0; 199], vec![0.0]].concat();
        whiten(&mut almost_empty);
        assert_eq!(almost_empty, [vec![250.0; 199], vec![0.0]].concat());
    }
}
