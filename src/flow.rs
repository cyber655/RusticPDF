//! Line breaks while typing. A PDF only knows letters at fixed places, so the
//! width of a column and the lines of a paragraph have to be guessed from how
//! the text is laid out.

use crate::addresses;
use crate::font::UNKNOWN;
use crate::geom::{Affine, Point};
use crate::scene::{Line, Place, Rgb, Scene, Unit};
use std::collections::HashSet;
use std::ops::Range;

/// Where a line that gets too long continues. All positions are in the
/// coordinates of the edited line: x along its baseline, y upwards.
#[derive(Clone, Debug)]
pub struct Flow {
    /// The edited line and the lines of its paragraph below it.
    pub lines: Vec<usize>,
    /// All of these lines are edited, not just the first one.
    pub whole: bool,
    /// The line the paragraph begins with, which may be above the edited one.
    first: usize,
    /// How each of the lines goes on in the next one.
    joins: Vec<Join>,
    /// Baselines of these lines, and where they start.
    rows: Vec<f64>,
    starts: Vec<f64>,
    /// Text may go this far to the right.
    limit: f64,
    /// A single word may go that much farther before it is divided: into the gap in front
    /// of the next column.
    spare: f64,
    /// Where lines that have to be added start.
    left: f64,
    /// The text goes this far to the right, because its box now starts there.
    shift: f64,
    /// From one line that has to be added to the next.
    leading: f64,
    /// Both edges are straight, except in the last line.
    justified: bool,
    space: f64,
    size: f64,
    /// The items of a list. Each one is broken into lines on its own.
    blocks: Vec<Block>,
    /// Units of the edited line behind which the next column of a table starts,
    /// see [`Flow::with_columns`].
    columns: Vec<usize>,
}

/// An item of a list that is edited as a whole.
#[derive(Clone, Debug)]
struct Block {
    /// Where its lines are in those of the list.
    lines: Range<usize>,
    /// The first one is only the bullet, which is a text of its own.
    has_mark: bool,
    /// What it begins with: "•" or "3.", for example.
    bullet: Option<String>,
    /// Where the text behind that starts. The lines below can start elsewhere.
    text: f64,
    /// Its text, in the coordinates of the list.
    flow: Flow,
}

/// A line while the words are arranged, also an empty one between two others.
struct Row {
    y: f64,
    start: f64,
    /// It has to be filled again.
    changed: bool,
}

/// Lines of an item while they are arranged.
struct Group {
    flow: Flow,
    /// Where the words of every line are in the list, and what they are.
    places: Vec<Vec<WordAt>>,
    words: Vec<Vec<Word>>,
    /// Where the lines were.
    heights: Vec<f64>,
    changed: Vec<bool>,
    /// The item it was or came from.
    block: usize,
    /// It is a new item, or text outside of the list.
    is_typed: bool,
    /// How far such text is below the line above, if it was there before.
    gap: Option<f64>,
}

impl Group {
    /// Take off what begins with the next new item.
    fn split(&mut self) -> Option<Group> {
        let is_empty = |w: &Word| w.joint.is_break() && w.x1 <= w.x0;
        let mut has_text = false;
        let mut at = None;
        for (r, line) in self.words.iter().enumerate() {
            for (w, word) in line.iter().enumerate() {
                if matches!(word.joint, Joint::Item | Joint::Outer) && has_text {
                    at = at.or(Some((r, w)));
                }
                has_text |= !is_empty(word) || word.joint == Joint::Outer;
            }
        }
        let (r, w) = at?;
        // Text that was outside of the list before stays where it is.
        let was_outer = r > 0 && matches!(self.flow.joins.get(r - 1), Some(Join::Outer(_)));
        let is_old = was_outer && self.words[r][w].joint == Joint::Outer && self.words[r][..w].iter().all(is_empty);
        let gap = is_old.then(|| (self.heights[r - 1] - self.heights[r]) / self.flow.breaks(r).max(1) as f64);
        // Below a line that keeps some of its words.
        let keeps = (w > 0) as usize;
        let mut below = Group {
            flow: self.flow.clone(),
            places: self.places.split_off(r + keeps),
            words: self.words.split_off(r + keeps),
            heights: self.heights[r..].to_vec(),
            changed: self.changed[r..].to_vec(),
            block: self.block,
            is_typed: true,
            gap,
        };
        if w > 0 {
            below.places.insert(0, self.places[r].split_off(w));
            below.words.insert(0, self.words[r].split_off(w));
            self.changed[r] = true;
        }
        below.changed[0] |= !is_old;
        below.flow.rows = self.flow.rows[r..].to_vec();
        below.flow.starts = self.flow.starts[r..].to_vec();
        below.flow.joins = self.flow.joins[r.min(self.flow.joins.len())..].to_vec();
        self.flow.rows.truncate(r + keeps);
        self.flow.starts.truncate(r + keeps);
        self.flow.joins.truncate((r + keeps).saturating_sub(1));
        self.heights.truncate(r + keeps);
        self.changed.truncate(r + keeps);
        Some(below)
    }
}

/// A line break that was typed. The PDF gets the letters behind it in another
/// place, and a mark, see [`crate::scene::BREAK_MARK`].
pub const BREAK: char = '\u{2028}';
/// The same behind an item, but the text below is outside of the list: it starts
/// where the text in front of the list does.
pub const OUTER: char = '\u{2029}';

pub fn is_break(c: char) -> bool {
    matches!(c, BREAK | OUTER)
}

/// The gap in front of a column in the edited text. A space that is typed at the
/// end of a table cell cannot be confused with it.
pub const COLUMN: &str = "\t";

/// Text of a unit of a line, some of which are gaps in front of `columns`.
pub fn unit_text<'a>(line: &'a Line, unit: usize, columns: &[usize]) -> &'a str {
    if columns.contains(&unit) { COLUMN } else { &line.units[unit].text }
}

/// Line spacing 1.0, in parts of the font size.
pub const SINGLE: f64 = 1.2;
/// Lines this far apart belong together if nothing speaks against it, in parts
/// of the font size.
const CLOSE: f64 = 1.9;
/// Up to here they do if the text clearly goes on.
const FAR: f64 = 3.2;
/// And items of a list if they were typed, or got wider gaps, in this app.
const TYPED: f64 = 8.0;
/// Other items of a list may have some space between them.
const LOOSE: f64 = 2.2;
/// The cell of a table is at least this wide, in parts of the font size, even if text in
/// front of it has pushed it along.
const LEAST_CELL: f64 = 2.0;
/// Text ends this far in front of the next column, in parts of the font size.
const COLUMN_GAP: f64 = 0.6;
/// And this far in front of the edge of the page, in points.
const LEAST_MARGIN: f64 = 18.0;

/// How far a word moves (x, y).
pub type Shift = (f64, f64);
/// Which word: (line, position in the line).
pub type WordAt = (usize, usize);

/// Extent of a word along the baseline of the edited line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Word {
    pub x0: f64,
    pub x1: f64,
    pub joint: Joint,
}

impl Word {
    /// Where it was before anything was typed in front of its column.
    fn place(&self) -> f64 {
        if let Joint::Column(x) = self.joint { x } else { self.x0 }
    }
}

/// What is between a word and the one before.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Joint {
    Space,
    /// Nothing: both are parts of one word and stay together, unless that is longer than
    /// a whole line.
    Glued,
    /// The word was divided here. The hyphen has this width and disappears if
    /// both parts get into one line; it is 0.0 for one that always stays.
    Hyphen(f64),
    /// A typed line break. Such a word begins right behind it, with the spaces
    /// there, and is empty if the line is.
    Break,
    /// A typed line break in front of the bullet of a new item.
    Item,
    /// And one behind which the text is outside of the list, see [`OUTER`].
    Outer,
    /// The gap in front of a column, which starts here if there is enough space.
    Column(f64),
}

impl Joint {
    pub fn is_break(self) -> bool {
        matches!(self, Joint::Break | Joint::Item | Joint::Outer)
    }
}

/// How a line of a paragraph goes on in the next one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Join {
    Space,
    /// "para-" and "graph"
    Divided,
    /// "well-" and "known", or a word that was too long for one line
    Compound,
    /// The line ends early on purpose. So many line breaks are here.
    Broken(usize),
    /// The same, and the next line is outside of the list, see [`OUTER`].
    Outer(usize),
}

/// The text of one line of a paragraph while it is edited.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub text: String,
    /// A space follows that cannot be seen: the line just ends there.
    pub space: bool,
    /// Line breaks that follow, typed at an earlier time.
    pub breaks: usize,
    /// The last one of them is [`OUTER`].
    pub outer: bool,
}

impl Segment {
    pub fn chars(&self) -> usize {
        self.text.chars().count() + self.space as usize + self.breaks
    }

    /// What follows without being in the PDF.
    fn unseen(&self) -> impl Iterator<Item = char> {
        let breaks = std::iter::repeat_n(BREAK, self.breaks - self.outer as usize);
        self.space.then_some(' ').into_iter().chain(breaks).chain(self.outer.then_some(OUTER))
    }

    fn ends_word(&self) -> bool {
        self.space || self.breaks > 0 || self.text.ends_with(char::is_whitespace)
    }

    /// The text ends with an empty line that was typed.
    fn ends_empty(&self) -> bool {
        self.text.chars().rev().take_while(|c| c.is_whitespace()).any(is_break)
    }
}

/// The text of a paragraph as one piece.
pub fn joined(segments: &[Segment]) -> String {
    segments.iter().flat_map(|s| s.text.chars().chain(s.unseen())).collect()
}

/// Whether lines of a text were broken only because they were full. `carets` are the
/// places of its characters, along the baseline and above it.
pub fn is_wrapped(text: &str, carets: &[Point], size: f64) -> bool {
    let breaks = text.chars().filter(|c| is_break(*c)).count();
    carets.windows(2).filter(|w| w[0].1 - w[1].1 > 0.5 * size).count() > breaks
}

/// What was replaced in a text (characters), and what is there now.
pub fn difference(old: &str, new: &str) -> (Range<usize>, Range<usize>) {
    let (old, new): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    // From the end first: a space typed at the end of a line stays there.
    let most = old.len().min(new.len());
    let tail = (0..most).take_while(|i| old[old.len() - 1 - i] == new[new.len() - 1 - i]).count();
    let head = (0..most - tail).take_while(|i| old[*i] == new[*i]).count();
    (head..old.len() - tail, head..new.len() - tail)
}

/// Put a change of the joined text into the lines it belongs to, so that all
/// others stay as they are.
pub fn change(segments: &mut [Segment], new: &str) {
    let (gone, added) = difference(&joined(segments), new);
    let (head, added) = (gone.start, new.chars().skip(added.start).take(added.len()).collect::<Vec<char>>());

    let mut start = 0;
    for s in segments.iter_mut() {
        let (count, len) = (s.chars(), s.text.chars().count());
        let keep = |i: usize| !gone.contains(&(start + i));
        s.outer = s.outer && keep(count - 1);
        s.breaks = (count - s.breaks..count).filter(|i| keep(*i)).count();
        s.space = s.space && keep(len);
        s.text = s.text.chars().enumerate().filter(|(i, _)| keep(*i)).map(|(_, c)| c).collect();
        start += count;
    }
    if added.is_empty() {
        return;
    }
    let (mut start, last) = (0, segments.len() - 1);
    for (i, s) in segments.iter_mut().enumerate() {
        let end = start + s.chars();
        if head < end || head == end && !s.ends_word() || i == last {
            let mut text: Vec<char> = s.text.chars().collect();
            // On an empty line between two breaks.
            let above = (head - start).saturating_sub(text.len() + s.space as usize);
            if above > 0 {
                text.extend(s.unseen().take(s.space as usize + above));
                (s.space, s.breaks) = (false, s.breaks - above);
                s.outer = s.outer && s.breaks > 0;
            }
            let at = (head - start).min(text.len());
            text.splice(at..at, added.iter().copied());
            s.text = text.into_iter().collect();
            return;
        }
        start = end;
    }
}

/// How a line lies relative to the edited one.
struct Seen {
    line: usize,
    left: f64,
    right: f64,
    y: f64,
    size: f64,
    first_word: f64,
    /// Number of typed line breaks in front.
    breaks: usize,
    /// Number of the box it is in, if the width of that was chosen.
    text_box: Option<u32>,
    /// Left edge of the bullet of an item, which is in the line or beside it.
    bullet: Option<f64>,
    /// The bullet, if it is a text of its own.
    mark: Option<usize>,
    /// Could belong to the same paragraph, going by font size and stream.
    alike: bool,
}

/// What does not depend on where a line is seen from.
pub struct LineFacts {
    /// Left and right end of the first word, and right end of the last one.
    words: Option<(f64, f64, f64)>,
    /// See [`text_size`].
    size: f64,
    breaks: usize,
    text_box: Option<u32>,
    starts_item: bool,
    /// The text is short enough for a bullet.
    is_like_bullet: bool,
    /// The columns of a table are in it, with wide gaps between them.
    is_row: bool,
}

pub fn facts_of(scene: &Scene) -> Vec<LineFacts> {
    let facts = |(i, l): (usize, &Line)| {
        let words = word_ranges(l);
        let text = scene.text(i, 0..l.units.len());
        let size = text_size(scene, l);
        let space = usual_space(scene, l, size);
        let ends = |first: &Range<usize>, last: &Range<usize>| {
            let (left, right) = l.extent(first);
            (left, right, l.extent(last).1)
        };
        LineFacts {
            words: words.first().zip(words.last()).map(|(first, last)| ends(first, last)),
            size,
            breaks: scene.breaks(i),
            text_box: scene.text_box(i).map(|b| b.id),
            starts_item: looks_like_item(scene, i) && !goes_on_from_above(scene, i),
            // Fonts with symbols can have any letter for it.
            is_like_bullet: is_bullet(text.trim()) || text.trim().chars().count() == 1,
            is_row: !looks_like_item(scene, i) && is_table_row(l, &gaps_of(l), space, size),
        }
    };
    scene.lines.iter().enumerate().map(facts).collect()
}

/// All lines with the same direction, seen from one of them.
fn seen_from(scene: &Scene, line: usize) -> Vec<Seen> {
    let own = &scene.lines[line];
    let facts = scene.facts();
    let size = facts[line].size;
    let stream = scene.runs[own.runs[0]].stream;
    let inverse = own.frame.invert().unwrap_or(Affine::IDENTITY);
    let see = |(i, l): (usize, &Line)| {
        let (f, g) = (&l.frame, &own.frame);
        if f.a * g.a + f.b * g.b < 0.9999 || f.det() * g.det() < 0.0 {
            return None;
        }
        let known = &facts[i];
        let (a, b, end) = known.words?;
        let (x, y) = inverse.apply((f.e, f.f));
        let most = known.size;
        // Capitals can be smaller than the text around them.
        let is_close = |a: f64, b: f64| (a / b - 1.0).abs() < 0.08;
        let same_size = is_close(most, size) || is_close(l.size, own.size);
        Some(Seen {
            line: i,
            left: x + a,
            right: x + end,
            y,
            size: most,
            first_word: b - a,
            breaks: known.breaks,
            text_box: known.text_box,
            bullet: known.starts_item.then_some(x + a),
            mark: None,
            alike: same_size && scene.runs[l.runs[0]].stream == stream,
        })
    };
    let mut seen: Vec<Seen> = scene.lines.iter().enumerate().filter_map(see).collect();
    let is_short = |s: &Seen| facts[s.line].is_like_bullet && s.right - s.left < 3.0 * s.size;
    let mut short: Vec<usize> = (0..seen.len()).filter(|i| is_short(&seen[*i])).collect();
    // By height: a page can have thousands of lines, and few are beside each other.
    short.sort_by(|a, b| seen[*a].y.total_cmp(&seen[*b].y));
    for i in 0..seen.len() {
        let (y, reach) = (seen[i].y, 0.6 * seen[i].size);
        let from = short.partition_point(|k| seen[*k].y < y - reach);
        let near = short[from..].iter().copied().take_while(|k| seen[*k].y <= y + reach);
        let beside = near.filter(|k| is_bullet_of(scene, &seen[*k], &seen[i])).min();
        if let Some((left, line)) = beside.map(|k| (seen[k].left, seen[k].line)) {
            seen[i].bullet = Some(left);
            seen[i].mark = is_mark(scene, line).then_some(line);
        }
    }
    seen
}

/// The lines that are the bullet of another one.
fn marks_of(seen: &[Seen]) -> HashSet<usize> {
    seen.iter().filter_map(|l| l.mark).collect()
}

/// Whether there is no other text beside a line, except its bullet. Rows of a
/// table have some.
fn is_alone(scene: &Scene, seen: &[Seen], l: &Seen) -> bool {
    let is_beside = |s: &&Seen| s.line != l.line && (s.y - l.y).abs() < 0.5 * l.size && !is_raised(s, l.size);
    let mut beside = seen.iter().filter(is_beside);
    beside.next().is_none_or(|s| is_bullet_of(scene, s, l)) && beside.next().is_none()
}

/// A line without the spaces at its end.
pub fn visible_units(line: &Line) -> Range<usize> {
    0..line.units.iter().rposition(|u| !u.is_space()).map_or(0, |last| last + 1)
}

/// Ranges of units that are words.
pub fn word_ranges(line: &Line) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = vec![];
    for (i, _) in line.units.iter().enumerate().filter(|(_, u)| !u.is_space()) {
        match out.last_mut() {
            Some(r) if r.end == i => r.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

/// The gaps between the words of a line: the unit in front of the next word, and how
/// wide the gap is.
fn gaps_of(line: &Line) -> Vec<(usize, f64)> {
    let gap = |w: &[Range<usize>]| (w[1].start - 1, line.units[w[1].start].x0 - line.units[w[0].end - 1].x1);
    word_ranges(line).windows(2).map(gap).collect()
}

/// The narrowest gap that is that of a tab or between columns.
fn least_gap(space: f64, size: f64) -> f64 {
    3.0 * space.max(0.2 * size)
}

fn is_wide(gap: f64, space: f64, size: f64) -> bool {
    gap >= least_gap(space, size)
}

/// Whether a line with these `gaps` is the row of a table, and not justified. Rows
/// also end at the same edge, and their gaps are wider than a space.
fn is_table_row(line: &Line, gaps: &[(usize, f64)], space: f64, size: f64) -> bool {
    // Stretching a line makes all of its gaps wider, and none of them this wide.
    let smallest = gaps.iter().map(|(_, gap)| *gap).fold(f64::MAX, f64::min);
    let is_apart = |gap: f64| is_wide(gap, space, size) && (gap > 2.0 * size || gap > 3.0 * smallest);
    let Some((last, _)) = gaps.iter().rfind(|(_, gap)| is_apart(*gap)) else { return false };
    // Behind the number of a paragraph there is a wide gap as well, but then
    // comes most of the line.
    let (from, to) = line.extent(&visible_units(line));
    to - line.units[last + 1].x0 < 0.5 * (to - from)
}

/// Width of a normal space in the font a line begins with, if it has one.
fn space_width(scene: &Scene, line: &Line) -> Option<f64> {
    let run = &scene.runs[line.runs[0]];
    let font = &scene.fonts[run.font];
    let width = font.width(font.encode(' ')?);
    let space = (width / 1000.0 * run.size + run.char_space) * run.h_scale * run.scale();
    (space > 0.1 * line.size).then_some(space)
}

/// The same, also for a font that has none.
fn usual_space(scene: &Scene, line: &Line, size: f64) -> f64 {
    space_width(scene, line).unwrap_or(0.26 * size)
}

/// "•", "–", "3.", "a)" and the like.
fn is_bullet(word: &str) -> bool {
    let body = word.trim_start_matches('(').trim_end_matches(['.', ')']);
    match word.chars().count() {
        // Arrows, squares, check marks and what symbol fonts have.
        1 => "•‣–—-*·".contains(word) || word.contains(|c| matches!(c, '\u{2190}'..='\u{2bff}' | '\u{e000}'..='\u{f8ff}')),
        n => n <= 4 && word.ends_with(['.', ')']) && (body.chars().all(|c| c.is_ascii_digit()) || body.len() == 1),
    }
}

const HYPHENS: [char; 3] = ['-', '\u{ad}', '\u{2010}'];

/// Whether a mail address was too long for the upper line and ends in the lower one.
fn is_divided_address(scene: &Scene, upper: usize, lower: usize) -> bool {
    let text = |line: usize| scene.text(line, 0..scene.lines[line].units.len());
    looks_alike(scene, upper, lower) && addresses::goes_on(&text(upper), &text(lower))
}

fn join(scene: &Scene, upper: usize, lower: usize) -> Join {
    if scene.continues_word(lower) || is_divided_address(scene, upper, lower) {
        return Join::Compound;
    }
    let text = |i: usize| scene.text(i, 0..scene.lines[i].units.len());
    let (upper, lower) = (text(upper), text(lower));
    let Some(start) = upper.strip_suffix(HYPHENS) else { return Join::Space };
    let left = start.rsplit(char::is_whitespace).next().unwrap_or("");
    let right = lower.split_whitespace().next().unwrap_or("");
    // "Vor- und Nachteile", or a dash.
    if !left.ends_with(char::is_alphanumeric) || ["und", "oder", "bzw.", "and", "or"].contains(&right) {
        return Join::Space;
    }
    let is_letter = |c: Option<char>| c.is_some_and(char::is_alphabetic);
    let divided = is_letter(left.chars().last()) && right.starts_with(char::is_lowercase);
    // The same word somewhere else on the page shows what the hyphen is for.
    let word = |s: &str| s.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
    let compound = word(&format!("{left}-{right}"));
    let known = || (0..scene.lines.len()).any(|i| text(i).split_whitespace().any(|w| word(w) == compound));
    if divided && !known() { Join::Divided } else { Join::Compound }
}

/// The lines of the paragraph or list a line belongs to, from top to bottom.
/// Bullets that are a text of their own come before the line beside them.
pub fn paragraph(scene: &Scene, line: usize) -> Vec<usize> {
    list(scene, line).iter().flat_map(Part::lines).collect()
}

/// An item of a list, or a paragraph.
#[derive(Clone, Debug)]
struct Part {
    /// The bullet, if it is a text of its own.
    mark: Option<usize>,
    lines: Vec<usize>,
    /// What the item begins with. Nothing else is beside it.
    bullet: Option<Bullet>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Bullet {
    Symbol,
    Number,
    Letter,
}

impl Bullet {
    fn of(word: &str) -> Bullet {
        let is = |f: fn(char) -> bool| word.chars().count() > 1 && word.contains(f);
        if is(char::is_numeric) {
            Bullet::Number
        } else if is(char::is_alphabetic) {
            Bullet::Letter
        } else {
            Bullet::Symbol
        }
    }
}

/// "(3)" or "b.", taken apart.
struct Number<'a> {
    front: &'a str,
    body: &'a str,
    back: &'a str,
}

impl Number<'_> {
    fn of(bullet: &str) -> Option<Number<'_>> {
        let body = bullet.trim_start_matches('(').trim_end_matches(['.', ')']);
        let at = bullet.find(body)?;
        let is_number = !body.is_empty() && body.chars().all(|c| c.is_ascii_digit());
        let is_letter = body.len() == 1 && body.chars().all(|c| c.is_ascii_alphabetic());
        let number = Number { front: &bullet[..at], body, back: &bullet[at + body.len()..] };
        (!number.back.is_empty() && (is_number || is_letter)).then_some(number)
    }

    fn is_same_kind(a: &str, b: &str) -> bool {
        let kind = |c: Option<char>| c.map(|c| (c.is_ascii_digit(), c.is_ascii_uppercase()));
        let is_same = |(a, b): (Number, Number)| {
            (a.front, a.back, kind(a.body.chars().next())) == (b.front, b.back, kind(b.body.chars().next()))
        };
        Number::of(a).zip(Number::of(b)).is_some_and(is_same)
    }

    /// Whether two bullets could be of items next to each other: "2." and "3.", or
    /// the same if they are no numbers.
    fn are_neighbors(a: &str, b: &str) -> bool {
        match (Number::of(a), Number::of(b)) {
            (Some(x), Some(y)) => x.next().as_deref() == Some(b) || y.next().as_deref() == Some(a),
            _ => a == b,
        }
    }

    /// "(4)" or "c.". There is nothing behind "z".
    fn next(&self) -> Option<String> {
        let body = match self.body.parse::<u32>() {
            Ok(n) => (n + 1).to_string(),
            Err(_) => {
                let next = (self.body.as_bytes()[0] + 1) as char;
                next.is_ascii_alphabetic().then(|| next.to_string())?
            }
        };
        Some(format!("{}{body}{}", self.front, self.back))
    }
}

impl Part {
    fn lines(&self) -> impl Iterator<Item = usize> {
        self.mark.into_iter().chain(self.lines.iter().copied())
    }

    fn of(scene: &Scene, line: usize) -> Part {
        let seen = seen_from(scene, line);
        let beside = seen.iter().find(|l| l.mark == Some(line)).map(|l| l.line);
        let lines = piece(scene, beside.unwrap_or(line));
        let text = |l: usize| scene.text(l, 0..scene.lines[l].units.len());
        let first = seen.iter().find(|l| l.line == lines[0]);
        let first = first.filter(|l| text(l.line).contains(char::is_alphabetic) && is_alone(scene, &seen, l));
        let mark = first.and_then(|l| l.mark);
        let bullet = mark.or(first.map(|l| l.line).filter(|l| starts_item(scene, *l)));
        let bullet = bullet.map(|l| Bullet::of(text(l).split_whitespace().next().unwrap_or("")));
        Part { mark, lines, bullet }
    }

    /// The closest line above (1.0) or below (-1.0) in the same column that is
    /// not only a bullet.
    fn closest<'a>(&self, scene: &Scene, seen: &'a [Seen], up: f64) -> Option<&'a Seen> {
        let size = text_size(scene, &scene.lines[self.lines[0]]);
        let own = || seen.iter().filter(|l| self.lines().any(|o| o == l.line));
        let left = own().map(|l| l.left).fold(f64::MAX, f64::min);
        let right = own().map(|l| l.right).fold(f64::MIN, f64::max);
        let marks = marks_of(seen);
        let shares_column = |l: &&Seen| l.left < right && l.right > left && !is_raised(l, size) && !marks.contains(&l.line);
        let near = seen.iter().filter(shares_column).filter(|l| l.y * up > 0.4 * size);
        near.min_by(|a, b| (a.y * up).total_cmp(&(b.y * up)))
    }

    /// The next item, and how far below it is. That does not matter for typed
    /// ones, and for the text that leads to a list.
    fn below(&self, scene: &Scene) -> Option<(Part, Option<f64>)> {
        let seen = seen_from(scene, *self.lines.last()?);
        let next = self.closest(scene, &seen, -1.0).filter(|l| l.alike)?;
        let (gap, size, start) = (-next.y, next.size, next.bullet?);
        let part = Part::of(scene, next.line);
        if part.lines[0] != next.line {
            return None;
        }
        let breaks = part.mark.map_or(next.breaks, |m| scene.breaks(m).max(next.breaks));
        if breaks > 0 && gap / (breaks as f64) < TYPED * size {
            return Some((part, None));
        }
        let Some(own) = seen.iter().find(|l| l.line == self.lines[0])?.bullet else {
            return self.leads_to(scene, &seen, &part, (start, gap)).then_some((part, None));
        };
        // "A." right below "1." is the text below a heading.
        let is_nested = (start - own).abs() > 0.5 * size;
        let fits = self.bullet.is_some() && (self.bullet == part.bullet || is_nested && part.bullet.is_some());
        (fits && gap < LOOSE * size && (start - own).abs() < 6.0 * size).then_some((part, Some(gap)))
    }

    /// Whether this is the text in front of a list, such as "This includes:". It
    /// looks the same, and the gap is not larger than the others. `start` is the
    /// left edge of the bullet.
    fn leads_to(&self, scene: &Scene, seen: &[Seen], list: &Part, (start, gap): (f64, f64)) -> bool {
        let last = self.lines[self.lines.len() - 1];
        let Some(own) = seen.iter().find(|l| l.line == last) else { return false };
        let below = list.below(scene);
        // A single number is more likely that of a heading.
        let is_list = list.bullet == Some(Bullet::Symbol) || list.bullet.is_some() && below.is_some();
        let has_letters = scene.text(last, 0..scene.lines[last].units.len()).contains(char::is_alphabetic);
        let is_in_column = (-0.6..6.0).contains(&((start - own.left) / own.size));
        if !is_list || !has_letters || !is_in_column || !is_alone(scene, seen, own) {
            return false;
        }
        let id = |line: usize| scene.text_box(line).map(|b| b.id);
        let (a, b) = (look_of(scene, last), look_of(scene, list.lines[0]));
        let is_alike = a.color == b.color && scene.fonts[a.font].name == scene.fonts[b.font].name;
        let between = |lines: &[usize]| baselines(scene, lines).windows(2).map(|w| w[0] - w[1]).reduce(f64::min);
        let gaps = [between(&self.lines), between(&list.lines), below.and_then(|(_, gap)| gap)];
        let is_close = gap < 1.35 * own.size;
        let fits = match gaps.into_iter().flatten().reduce(f64::min) {
            Some(usual) => gap < 1.04 * usual && (is_close || gap > 0.96 * usual),
            None => is_close,
        };
        is_alike && fits && gap < CLOSE * own.size && id(last) == id(list.lines[0])
    }

    /// The item above.
    fn above(&self, scene: &Scene) -> Option<(Part, Option<f64>)> {
        let part = Part::of(scene, self.closest(scene, &seen_from(scene, self.lines[0]), 1.0)?.line);
        let (next, gap) = part.below(scene)?;
        (next.lines[0] == self.lines[0]).then_some((part, gap))
    }
}

/// The items of the list a line belongs to. Other text is a list of one.
fn list(scene: &Scene, line: usize) -> Vec<Part> {
    let mut parts = vec![Part::of(scene, line)];
    // Between one item and the next, unless that was typed.
    let mut gaps: Vec<Option<f64>> = vec![];
    while let Some((part, gap)) = parts[parts.len() - 1].below(scene) {
        parts.push(part);
        gaps.push(gap);
    }
    let mut own = 0;
    while let Some((part, gap)) = parts[0].above(scene) {
        parts.insert(0, part);
        gaps.insert(0, gap);
        own += 1;
    }
    // A clearly larger gap is between two lists.
    let is_end = |i: usize| {
        let near = [i.checked_sub(1), Some(i + 1)].into_iter().flatten().filter_map(|k| *gaps.get(k)?).reduce(f64::min);
        gaps[i].zip(near).is_some_and(|(gap, near)| gap > 1.5 * near)
    };
    let first = (0..own).rev().find(|i| is_end(*i)).map_or(0, |i| i + 1);
    let last = (own..gaps.len()).find(|i| is_end(*i)).unwrap_or(gaps.len());
    parts.drain(first..=last).collect()
}

/// The lines of a paragraph or of a single item of a list, without its bullet
/// if that is a text of its own.
pub fn piece(scene: &Scene, line: usize) -> Vec<usize> {
    let around = |l: usize| {
        let flow = Flow::of(scene, l);
        let flow = if flow.first == l { flow } else { Flow::of(scene, flow.first) };
        Some(flow.lines).filter(|lines| lines.contains(&line))
    };
    let own = around(line).unwrap_or(vec![line]);
    if own.len() > 1 {
        return own;
    }
    // The last line can be closer to what follows than to its own paragraph.
    line_above(scene, line).and_then(around).unwrap_or(own)
}

/// The closest line above in the same column.
fn line_above(scene: &Scene, line: usize) -> Option<usize> {
    let own = &scene.lines[line];
    let inverse = own.frame.invert()?;
    let (left, right) = own.extent(&visible_units(own));
    let height = |l: &Line| {
        let (x, y) = inverse.apply((l.frame.e, l.frame.f));
        let (a, b) = l.extent(&visible_units(l));
        let is_near = (0.4 * own.size..FAR * own.size).contains(&y) && x + a < right && x + b > left;
        is_near.then_some(y)
    };
    let above = scene.lines.iter().enumerate().filter_map(|(i, l)| Some((i, height(l)?)));
    above.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
}

/// Of some selected text, the part that shows how it looks: not the bullet.
pub fn sample(scene: &Scene, parts: &[(usize, Range<usize>)]) -> Option<(usize, Range<usize>)> {
    let (line, units) = parts.first()?;
    let is_whole = units.len() == scene.lines[*line].units.len();
    let words = word_ranges(&scene.lines[*line]);
    match parts.get(1) {
        Some(below) if words.len() == 1 && is_mark(scene, *line) => Some(below.clone()),
        _ if is_whole && starts_item(scene, *line) => Some((*line, words[1].start..units.end)),
        _ => Some((*line, units.clone())),
    }
}

/// Number of characters in front of the text of an item.
pub fn chars_before_text(text: &str) -> usize {
    let bullet = text.split_whitespace().next().filter(|w| is_bullet(w));
    let Some(bullet) = bullet else { return 0 };
    let rest = &text[text.find(bullet).unwrap_or(0) + bullet.len()..];
    let blank = rest.chars().take_while(|c| c.is_whitespace()).count();
    if blank < rest.chars().count() { text.chars().count() - rest.chars().count() + blank } else { 0 }
}

/// The text of whole lines for the clipboard. What does not belong to the same
/// paragraph gets a line of its own.
pub fn text_of(scene: &Scene, mut lines: &[usize]) -> String {
    let mut out: Vec<String> = vec![];
    while !lines.is_empty() {
        let flow = Flow::whole(scene, lines);
        out.push(flow.plain(&flow.segments(scene), 0..usize::MAX).trim().into());
        lines = &lines[flow.lines.len()..];
    }
    out.join("\n")
}

/// Baselines of some lines, seen from the first one.
fn baselines(scene: &Scene, lines: &[usize]) -> Vec<f64> {
    let inverse = scene.lines[lines[0]].frame.invert().unwrap_or(Affine::IDENTITY);
    lines.iter().map(|l| &scene.lines[*l].frame).map(|f| inverse.apply((f.e, f.f)).1).collect()
}

/// Line spacing of some lines from top to bottom, in units of [`SINGLE`]. Larger
/// gaps between them, like empty lines, do not count.
pub fn spacing(scene: &Scene, lines: &[usize]) -> Option<f64> {
    let size = scene.lines[*lines.first()?].size;
    let rows = baselines(scene, lines);
    let gaps = rows.windows(2).zip(&lines[1..]).map(|(w, l)| (w[0] - w[1]) / scene.breaks(*l).max(1) as f64);
    gaps.filter(|g| *g > 0.1 * size).reduce(f64::min).map(|g| g / (SINGLE * size))
}

/// How far up each line moves when all gaps between them get larger by a factor.
pub fn spread(scene: &Scene, lines: &[usize], factor: f64) -> Vec<f64> {
    baselines(scene, lines).into_iter().map(|y| y * (factor - 1.0)).collect()
}

/// Whether a line stands on top of one that only a scan shows.
fn is_above_scan(scene: &Scene, line: usize) -> bool {
    let own = &scene.lines[line];
    let Some(inverse) = own.frame.invert() else { return false };
    let (x0, x1) = own.extent(&(0..own.units.len()));
    scene.scanned_lines.iter().any(|l| {
        let (from, to) = l.extent(&(0..l.units.len()));
        let (a, b) = (inverse.apply(l.frame.apply((from, 0.0))), inverse.apply(l.frame.apply((to, 0.0))));
        a.0 < x1 && b.0 > x0 && (-2.2 * own.size..-0.5 * own.size).contains(&((a.1 + b.1) / 2.0))
    })
}

/// Part of the baseline that is on the page.
fn page_extent(scene: &Scene, frame: &Affine) -> (f64, f64) {
    let b = &scene.page_box;
    let (mut from, mut to) = (f64::MIN, f64::MAX);
    for (at, dir, lo, hi) in [(frame.e, frame.a, b.x0, b.x1), (frame.f, frame.b, b.y0, b.y1)] {
        if dir.abs() > 1e-6 {
            let (p, q) = ((lo - at) / dir, (hi - at) / dir);
            (from, to) = (from.max(p.min(q)), to.min(p.max(q)));
        }
    }
    (from, to)
}

impl Flow {
    /// For editing all of these lines, which are a paragraph or a list.
    pub fn whole(scene: &Scene, lines: &[usize]) -> Flow {
        let mut parts = list(scene, lines[0]);
        let first = parts.iter().position(|p| p.lines().next() == Some(lines[0]));
        parts.drain(..first.unwrap_or(parts.len()));
        // Only what was asked for.
        let mut rest = lines;
        for p in &mut parts {
            let count = p.lines().zip(rest).take_while(|(a, b)| a == *b).count();
            rest = if count == p.lines().count() { &rest[count..] } else { &[] };
            p.lines.truncate(count.saturating_sub(p.mark.is_some() as usize));
        }
        parts.retain(|p| !p.lines.is_empty());
        match &parts[..] {
            [] => Flow::of_paragraph(scene, lines),
            // A single number is more likely that of a heading.
            [Part { mark: None, bullet, .. }] if *bullet != Some(Bullet::Symbol) => Flow::of_paragraph(scene, lines),
            _ => Flow::of_list(scene, &parts),
        }
    }

    fn of_list(scene: &Scene, parts: &[Part]) -> Flow {
        let first = parts[0].mark.unwrap_or(parts[0].lines[0]);
        let inverse = scene.lines[first].frame.invert().unwrap_or(Affine::IDENTITY);
        let place = |line: usize| inverse.apply((scene.lines[line].frame.e, scene.lines[line].frame.f));
        let mut blocks: Vec<Block> = vec![];
        for p in parts {
            let mut flow = Flow::of_paragraph(scene, &p.lines);
            let (x, y) = place(p.lines[0]);
            flow.rows.iter_mut().for_each(|r| *r += y);
            flow.starts.iter_mut().chain([&mut flow.left, &mut flow.limit]).for_each(|v| *v += x);
            if let Some(m) = p.mark {
                flow.starts[0] = place(m).0;
            }
            let start = blocks.last().map_or(0, |b| b.lines.end);
            let first = p.mark.unwrap_or(p.lines[0]);
            let word = word_ranges(&scene.lines[first]).first().map(|w| scene.text(first, w.clone()));
            let bullet = word.filter(|_| p.bullet.is_some());
            let own = &scene.lines[p.lines[0]];
            let text = word_ranges(own).get(p.mark.is_none() as usize).map_or(flow.left, |w| x + own.units[w.start].x0);
            if p.bullet.is_some() {
                flow.find_outer(scene, text);
            }
            blocks.push(Block { lines: start..start + p.lines().count(), has_mark: p.mark.is_some(), bullet, text, flow });
        }

        // An item of one line does not show how the others are broken.
        let size = blocks[0].flow.size;
        let long: Vec<&Flow> = blocks.iter().map(|b| &b.flow).filter(|f| f.lines.len() > 1).collect();
        let gaps = blocks.windows(2).map(|w| w[0].flow.rows[w[0].flow.rows.len() - 1] - w[1].flow.rows[0]);
        let leading = match long.iter().map(|f| f.leading).reduce(f64::min) {
            Some(leading) => leading,
            None => gaps.reduce(f64::min).filter(|g| *g < 1.35 * size).unwrap_or(SINGLE * size),
        };
        let limit = match long.iter().map(|f| f.limit).reduce(f64::max) {
            Some(limit) => limit,
            None => blocks.iter().map(|b| b.flow.limit).fold(f64::MAX, f64::min),
        };
        let right = |l: usize| place(l).0 + scene.lines[l].extent(&visible_units(&scene.lines[l])).1;
        let limit = parts.iter().flat_map(Part::lines).map(right).fold(limit, f64::max);
        let justified = long.iter().any(|f| f.justified);
        for b in &mut blocks {
            (b.flow.leading, b.flow.limit, b.flow.justified) = (leading, limit, justified);
            b.flow.spare = 0.0;
        }

        let mut out = Flow { first, lines: vec![], joins: vec![], rows: vec![], starts: vec![], ..blocks[0].flow.clone() };
        for (p, b) in parts.iter().zip(&blocks) {
            if !out.lines.is_empty() {
                out.joins.push(Join::Broken(p.lines().map(|l| scene.breaks(l)).next().unwrap_or(0).max(1)));
            }
            if p.mark.is_some() {
                out.joins.push(Join::Space);
                out.rows.push(b.flow.rows[0]);
                out.starts.push(b.flow.starts[0]);
            }
            out.lines.extend(p.lines());
            out.joins.extend(&b.flow.joins);
            out.rows.extend(&b.flow.rows);
            out.starts.extend(&b.flow.starts);
        }
        if let Some(width) = scene.box_width(first) {
            out.limit = out.sides().0 + width;
            blocks.iter_mut().for_each(|b| b.flow.limit = out.limit);
        }
        Flow { blocks, ..out }
    }

    /// Lines typed below an item can be outside of the list. `text` is where the
    /// text of the item starts, unless its second line shows it.
    fn find_outer(&mut self, scene: &Scene, text: f64) {
        let breaks: Vec<usize> = self.lines.iter().map(|l| scene.breaks(*l)).collect();
        let left = if breaks.get(1) == Some(&0) { self.starts[1] } else { text };
        for (n, breaks) in breaks.into_iter().enumerate().skip(1) {
            if breaks > 0 && self.starts[n] < left - 0.5 * self.size {
                self.joins[n - 1] = Join::Outer(breaks);
                self.left = left;
            }
        }
    }

    fn block(&self, nth: usize) -> Option<&Block> {
        self.blocks.iter().find(|b| b.lines.contains(&nth))
    }

    /// The line and the word that show how the bullet of an item looks.
    pub fn bullet_of(&self, nth: usize) -> Option<(usize, &str)> {
        let block = self.block(nth)?;
        Some((self.lines[block.lines.start], block.bullet.as_deref()?))
    }

    /// Whether a word behind a line break begins a new item in a line.
    pub fn is_bullet(&self, nth: usize, word: &str) -> bool {
        self.block(nth).and_then(|b| b.bullet.as_deref()).is_some_and(|b| Flow::is_like(b, word))
    }

    /// Whether two bullets could be in one list: the same, or both numbers.
    pub fn is_like(a: &str, b: &str) -> bool {
        a == b || Number::is_same_kind(a, b)
    }

    /// Whether an item starts with this line.
    pub fn starts_block(&self, nth: usize) -> bool {
        self.blocks.iter().any(|b| b.lines.start == nth)
    }

    /// The bullet of a line of the text, and where the text behind it starts
    /// (characters).
    fn bullet_in(&self, line: &[char]) -> Option<(String, usize)> {
        let word: String = line.iter().take_while(|c| !c.is_whitespace()).collect();
        let len = word.chars().count();
        let is_known = |b: &str| Flow::is_like(b, &word);
        let is_bullet = self.blocks.iter().filter_map(|b| b.bullet.as_deref()).any(is_known);
        (is_bullet && line.get(len).is_some_and(|c| c.is_whitespace())).then_some((word, len + 1))
    }

    /// Where a line of the text starts, and where it ends.
    fn line_at(text: &[char], at: usize) -> Range<usize> {
        let start = text[..at].iter().rposition(|c| is_break(*c)).map_or(0, |i| i + 1);
        let end = text[at..].iter().position(|c| is_break(*c)).map_or(text.len(), |i| at + i);
        start..end
    }

    /// The bullet right in front of a position, which goes with one key press.
    pub fn bullet_before(&self, text: &str, at: usize) -> Option<Range<usize>> {
        let text: Vec<char> = text.chars().collect();
        let line = Flow::line_at(&text, at.min(text.len()));
        let (_, len) = self.bullet_in(&text[line.clone()])?;
        (line.start + len == at).then_some(line.start..at)
    }

    /// Whether a line of a list begins at a position that has no bullet and is not
    /// outside of the list yet. `is_wrapped` says that the text above was only
    /// too long, so there is a space in front instead of a line break.
    pub fn can_leave_list(&self, text: &str, at: usize, is_wrapped: bool) -> bool {
        let text: Vec<char> = text.chars().collect();
        let Some(before) = at.checked_sub(1).and_then(|i| text.get(i)) else { return false };
        let begins = *before == BREAK || is_wrapped && before.is_whitespace() && !is_break(*before);
        !self.blocks.is_empty() && begins && self.bullet_in(&text[at..Flow::line_at(&text, at).end]).is_none()
    }

    /// Turn a line break that was just typed in front of `at` into a new item.
    /// Returns the texts on the way there, the last of which is the result, and
    /// where the cursor goes.
    pub fn new_item(&self, text: &str, at: usize) -> Option<(Vec<String>, usize)> {
        let mut text: Vec<char> = text.chars().collect();
        let above = Flow::line_at(&text, at.checked_sub(1)?);
        // Without a text, the item was one too many.
        let own = self.bullet_in(&text[above.clone()]);
        let is_last = text.get(at).is_none_or(|c| is_break(*c));
        if let Some((_, len)) = own
            && above.len() <= len
            && is_last
        {
            text.drain(above.start..at);
            return Some((vec![text.into_iter().collect()], above.start));
        }
        // The cursor was in front of the bullet.
        if self.bullet_in(&text[at..Flow::line_at(&text, at).end]).is_some() {
            return None;
        }
        // The line above may be one that was typed in an item.
        let mut line = above;
        let mut bullet = loop {
            if let Some((bullet, _)) = self.bullet_in(&text[line.clone()]) {
                break bullet;
            }
            let before = line.start.checked_sub(1)?;
            if text[before] == OUTER {
                return None;
            }
            line = Flow::line_at(&text, before);
        };
        let mut steps = vec![];
        let mut start = at;
        let mut cursor = None;
        // Numbers go on, also those of the items below.
        loop {
            let next = Number::of(&bullet).map(|n| n.next());
            let new = match next {
                Some(next) => next?,
                None if cursor.is_some() => break,
                None => bullet.clone(),
            };
            let old = if cursor.is_some() { bullet.chars().count() } else { 0 };
            if cursor.is_none() {
                text.splice(at..at, new.chars().chain([' ']));
                cursor = Some(at + new.chars().count() + 1);
            } else {
                text.splice(start..start + old, new.chars());
            }
            steps.push(text.iter().collect());
            // The next item with the number that was just given.
            let mut end = Flow::line_at(&text, start).end;
            let below = loop {
                if end >= text.len() {
                    break None;
                }
                let line = Flow::line_at(&text, end + 1);
                match self.bullet_in(&text[line.clone()]) {
                    Some((b, _)) if b == new => break Some(line.start),
                    // Items of an item, and lines without a bullet.
                    Some((b, _)) if Number::is_same_kind(&b, &new) => break None,
                    _ => end = line.end,
                }
            };
            let Some(below) = below.filter(|_| Number::of(&new).is_some()) else { break };
            (bullet, start) = (new, below);
        }
        Some((steps, cursor?))
    }

    /// Whether a line is only the bullet of the next one.
    pub fn is_mark(&self, nth: usize) -> bool {
        self.blocks.iter().any(|b| b.has_mark && b.lines.start == nth)
    }

    fn of_paragraph(scene: &Scene, lines: &[usize]) -> Flow {
        let mut flow = Flow { whole: true, ..Flow::of(scene, lines[0]) };
        let count = flow.lines.iter().zip(lines).take_while(|(a, b)| a == b).count();
        flow.lines.truncate(count);
        flow.rows.truncate(count);
        flow.starts.truncate(count);
        flow.joins.truncate(count - 1);
        flow
    }

    /// For editing one line.
    pub fn of(scene: &Scene, line: usize) -> Flow {
        let own = &scene.lines[line];
        let size = text_size(scene, own);
        let mut flow = Flow {
            lines: vec![line],
            whole: false,
            first: line,
            joins: vec![],
            rows: vec![0.0],
            starts: vec![0.0],
            limit: f64::MAX,
            spare: 0.0,
            left: 0.0,
            shift: 0.0,
            leading: SINGLE * size,
            justified: false,
            space: usual_space(scene, own, size),
            size,
            blocks: vec![],
            columns: vec![],
        };
        let seen = seen_from(scene, line);
        let Some(me) = seen.iter().position(|s| s.line == line) else { return flow };
        let around = Surroundings::of(scene, &seen, me, (flow.size, flow.space));
        let own = around.own;
        flow.left = own.left;
        flow.starts = vec![own.left];
        flow.first = around.first().line;

        let mut right = own.right;
        for (upper, lower) in around.below() {
            flow.lines.push(lower.line);
            flow.rows.push(lower.y);
            flow.starts.push(lower.left);
            flow.joins.push(around.join(upper, lower));
            flow.left = lower.left;
            right = right.max(lower.right);
        }
        if let Some(l) = around.leading.filter(|_| around.is_paragraph || !around.is_far() || flow.lines.len() > 1) {
            flow.leading = l;
        }
        flow.find_limit(&around, right);
        if flow.lines.len() == 1
            && let [_, text, ..] = &word_ranges(&scene.lines[line])[..]
            && starts_item(scene, line)
        {
            flow.left = scene.lines[line].units[text.start].x0;
        }
        flow
    }

    /// How far to the right the text may go. `right` is where it ends now.
    fn find_limit(&mut self, around: &Surroundings, right: f64) {
        let (scene, own, size) = (around.scene, around.own, self.size);
        self.justified = around.is_paragraph && around.is_justified();
        let edge = if around.is_paragraph { around.right } else { around.usual_limit() };
        // What is there already fits.
        self.limit = edge.max(right);
        // Separate lines can all get longer.
        let rows = if around.is_paragraph { &self.rows[..1] } else { &self.rows };
        if let Some(column) = around.next_column(rows).filter(|c| c - COLUMN_GAP * size < edge) {
            self.limit = (column - COLUMN_GAP * size).max(right);
            self.spare = (column - 0.05 * size - self.limit).max(0.0);
        }
        if self.lines.last().is_some_and(|l| is_above_scan(scene, *l)) {
            // What a picture shows below cannot make way for another line.
            self.limit = (page_extent(scene, &scene.lines[own.line].frame).1 - LEAST_MARGIN).max(own.right);
            (self.spare, self.justified) = (0.0, false);
        }
        if let Some(width) = scene.box_width(own.line) {
            (self.limit, self.spare) = (self.sides().0 + width, 0.0);
        }
    }

    /// The same, but text behind a wide gap in the edited line stays where it is,
    /// like the other columns of a table.
    pub fn with_columns(mut self, scene: &Scene) -> Flow {
        let line = &scene.lines[self.lines[0]];
        let gaps = gaps_of(line);
        if self.justified && !is_table_row(line, &gaps, self.space, self.size) {
            return self;
        }
        self.justified = false;
        let wide = gaps.into_iter().filter(|(_, gap)| self.is_wide(*gap)).map(|(unit, _)| unit);
        self.columns = wide.filter(|u| line.units[*u].text.chars().count() == 1).collect();
        self
    }

    /// The same if the text is the row of a table. Other text moves as a whole.
    pub fn with_columns_of_row(self, scene: &Scene) -> Flow {
        let is_row = self.blocks.is_empty() && scene.facts()[self.lines[0]].is_row;
        if is_row { self.with_columns(scene) } else { self }
    }

    /// The units of a line behind which a column starts.
    pub fn columns_of(&self, nth: usize) -> &[usize] {
        if nth == 0 { &self.columns } else { &[] }
    }

    /// See [`is_wide`].
    fn is_wide(&self, gap: f64) -> bool {
        is_wide(gap, self.space, self.size)
    }

    /// Words of a line of the flow, in the coordinates of the edited line.
    pub fn words(&self, scene: &Scene, nth: usize) -> Vec<Word> {
        let l = &scene.lines[self.lines[nth]];
        let Some(inverse) = scene.lines[self.lines[0]].frame.invert() else { return vec![] };
        let x = inverse.apply((l.frame.e, l.frame.f)).0;
        let word = |r: &Range<usize>| {
            let (x0, x1) = (x + l.units[r.start].x0, x + l.units[r.end - 1].x1);
            Word { x0, x1, joint: Joint::Space }
        };
        word_ranges(l).iter().map(word).collect()
    }

    /// Number of line breaks on purpose in front of a line.
    pub fn breaks(&self, nth: usize) -> usize {
        match nth.checked_sub(1).and_then(|i| self.joins.get(i)) {
            Some(Join::Broken(n) | Join::Outer(n)) => *n,
            _ => 0,
        }
    }

    /// The lines as they are before anything is typed. Many programs write a
    /// space at the end of every line. Nobody can see it, so it is left out.
    pub fn segments(&self, scene: &Scene) -> Vec<Segment> {
        let segment = |(i, l): (usize, &usize)| {
            let line = &scene.lines[*l];
            let text = visible_units(line).map(|u| unit_text(line, u, self.columns_of(i))).collect();
            let join = self.joins.get(i);
            let (space, outer) = (join == Some(&Join::Space), matches!(join, Some(Join::Outer(_))));
            Segment { text, space, breaks: self.breaks(i + 1), outer }
        };
        self.lines.iter().enumerate().map(segment).collect()
    }

    /// A part of the joined text for the clipboard: with normal line ends, and
    /// without the hyphens of words that were divided at the end of a line.
    pub fn plain(&self, segments: &[Segment], part: Range<usize>) -> String {
        let mut out = String::new();
        let mut at = 0;
        for (i, s) in segments.iter().enumerate() {
            let end = at + s.chars();
            let is_divided = !s.space && self.joins.get(i) == Some(&Join::Divided);
            for c in s.text.chars().chain(s.unseen()) {
                let is_hyphen = is_divided && at + 1 == end && HYPHENS.contains(&c) && part.contains(&end);
                if part.contains(&at) && !is_hyphen {
                    out.push(if is_break(c) { '\n' } else { c });
                }
                at += 1;
            }
        }
        out
    }

    /// Whether a line is edited, not only pushed down.
    pub fn is_edited(&self, nth: usize) -> bool {
        self.whole || nth == 0
    }

    /// Width of a normal space.
    pub fn space(&self) -> f64 {
        self.space
    }

    /// The same text in a font whose spaces have another width, as a part of
    /// the font size.
    pub fn with_space(&self, width: f64) -> Flow {
        let mut flow = self.clone();
        flow.space = width * flow.size;
        for b in &mut flow.blocks {
            b.flow.space = width * b.flow.size;
        }
        flow
    }

    /// Left and right edge of the column.
    pub fn sides(&self) -> (f64, f64) {
        (self.starts.iter().copied().fold(self.left, f64::min), self.limit)
    }

    /// Whether lines end only because they are full, as the page is now.
    pub fn is_wrapped(&self) -> bool {
        let is_full = |(nth, join): (usize, &Join)| !matches!(join, Join::Broken(_) | Join::Outer(_)) && !self.is_mark(nth);
        self.joins.iter().enumerate().any(is_full)
    }

    /// What is in front of the first word of a line. `hyphens` are the widths of
    /// the last characters of the lines above.
    pub fn joint(&self, segments: &[Segment], line: usize, hyphens: &[f64]) -> Joint {
        // Lines may have lost all their text.
        let Some(above) = segments[..line].iter().rposition(|s| s.chars() > 0) else { return Joint::Space };
        let s = &segments[above];
        if s.ends_empty() {
            return Joint::Glued;
        }
        if s.ends_word() || segments[line].text.starts_with(char::is_whitespace) {
            return Joint::Space;
        }
        match self.joins.get(above) {
            Some(Join::Divided) if s.text.ends_with(HYPHENS) => Joint::Hyphen(hyphens[above]),
            Some(Join::Compound) if s.text.ends_with(HYPHENS) => Joint::Hyphen(0.0),
            Some(Join::Compound) => Joint::Glued,
            _ if self.whole => Joint::Glued,
            _ => Joint::Space,
        }
    }

    /// The same text in a box with these sides.
    pub fn with_sides(&self, (left, right): (f64, f64)) -> Flow {
        let mut flow = self.clone();
        let shift = left - self.sides().0;
        flow.put_into(shift, right);
        for b in &mut flow.blocks {
            b.text += shift;
            b.flow.put_into(shift, right);
        }
        flow
    }

    fn put_into(&mut self, shift: f64, limit: f64) {
        self.starts.iter_mut().chain([&mut self.left]).for_each(|x| *x += shift);
        (self.shift, self.limit, self.spare) = (shift, limit, 0.0);
    }

    /// How far left and right a side of the box can be: a little text has to
    /// fit, and it stays on the page.
    pub fn sides_on_page(scene: &Scene, frame: &Affine) -> (f64, f64) {
        page_extent(scene, frame)
    }

    /// Break the lines again. Takes the words of every line of the flow, and
    /// which lines have to be filled again because of a change. Returns how far
    /// each word moves, and the words (line, word) that lose their hyphen.
    pub fn arrange(&self, words: &[Vec<Word>], changed: &[bool]) -> (Vec<Vec<Shift>>, Vec<WordAt>) {
        if self.blocks.is_empty() { self.arrange_lines(words, changed) } else { self.arrange_list(words, changed) }
    }

    /// Every item is broken into lines on its own. Those below it only move up
    /// or down, with the gaps they had.
    fn arrange_list(&self, words: &[Vec<Word>], changed: &[bool]) -> (Vec<Vec<Shift>>, Vec<WordAt>) {
        let is_empty = |w: &Word| w.joint.is_break() && w.x1 <= w.x0;
        let round = |v: f64| (v * 1e6).round() / 1e6;
        let mut moves: Vec<Vec<Shift>> = words.iter().map(|w| vec![(0.0, 0.0); w.len()]).collect();
        let mut hidden = vec![];
        // Where the text so far ends, and where its lines start.
        let (mut bottom, mut left) = (self.rows[0], self.blocks[0].flow.left);
        for mut g in self.groups(words, changed) {
            let head = &self.blocks[g.block];
            let (mut empty, mut along) = (vec![], vec![]);
            let drop = if g.is_typed && g.words[0][0].joint == Joint::Outer {
                g.words[0][0].joint = Joint::Space;
                if g.gap.is_some() {
                    g.flow.left = g.flow.starts[0];
                } else {
                    // Its places are already the new ones.
                    g.flow.shift = 0.0;
                    g.flow.left = self.sides().0;
                    g.flow.starts.fill(g.flow.left);
                    along = vec![g.flow.left - g.words[0][0].x0; g.words[0].len()];
                    for (w, by) in g.words[0].iter_mut().zip(&along) {
                        (w.x0, w.x1) = (w.x0 + by, w.x1 + by);
                    }
                }
                bottom - g.gap.unwrap_or(g.flow.leading) - g.flow.rows[0]
            } else if g.is_typed {
                g.words[0][0].joint = Joint::Space;
                // Its places below are already the new ones.
                g.flow.shift = 0.0;
                // The bullet and the text go where those of the other items are.
                let bullet = g.words[0][0];
                let left = head.flow.starts[0];
                let start = head.text.max(left + bullet.x1 - bullet.x0 + g.flow.space);
                let text = g.words[0].get(1).map_or(0.0, |w| w.x0);
                along = vec![start - text; g.words[0].len()];
                along[0] = left - bullet.x0;
                for (w, by) in g.words[0].iter_mut().zip(&along) {
                    (w.x0, w.x1) = (w.x0 + by, w.x1 + by);
                }
                bottom - self.item_gap(g.block) - g.flow.rows[0]
            } else {
                // Line breaks in front. All but the last one are empty lines.
                let mut breaks = 0;
                if let Some(r) = g.words.iter().position(|w| !w.is_empty()) {
                    let count = g.words[r].iter().take_while(|w| is_empty(w)).count();
                    g.words[r].drain(..count);
                    empty = g.places[r].drain(..count).map(|at| (at, g.heights[r])).collect();
                    breaks = count;
                    if let Some(w) = g.words[r].first_mut().filter(|w| w.joint.is_break()) {
                        w.joint = Joint::Space;
                        breaks += 1;
                    }
                }
                let (mut gap, mut step) = (breaks as f64 * g.flow.leading, g.flow.leading);
                if g.block > 0 {
                    let above = &self.blocks[g.block - 1].flow.rows;
                    let before = self.breaks(head.lines.start).max(1);
                    let old = above[above.len() - 1] - head.flow.rows[0];
                    let one = old / before as f64;
                    gap = old + (breaks as f64 - before as f64) * if breaks > before { g.flow.leading } else { one };
                    step = if breaks == before { one } else { step };
                }
                for (k, ((l, w), height)) in empty.drain(..).enumerate() {
                    let y = bottom - (k + 1) as f64 * step;
                    if words[l][w].joint == Joint::Outer {
                        left = self.sides().0;
                    }
                    moves[l][w] = (round(left - words[l][w].x0), round(y - height));
                }
                bottom - gap - g.flow.rows[0]
            };
            g.flow.rows.iter_mut().for_each(|y| *y += drop);

            let (shifts, gone) = g.flow.arrange_lines(&g.words, &g.changed);
            hidden.extend(gone.into_iter().map(|(r, w)| g.places[r][w]));
            let mut lowest = f64::MAX;
            for (r, row) in shifts.iter().enumerate() {
                for (i, ((l, w), (x, y))) in g.places[r].iter().zip(row).enumerate() {
                    lowest = lowest.min(g.flow.rows[r] + y);
                    let by = along.get(i).filter(|_| r == 0).copied().unwrap_or(0.0);
                    moves[*l][*w] = (round(x + by), round(g.flow.rows[r] + y - g.heights[r]));
                }
            }
            if lowest < f64::MAX {
                (bottom, left) = (lowest, g.flow.left);
            }
        }
        (moves, hidden)
    }

    /// From one item to the next.
    fn item_gap(&self, block: usize) -> f64 {
        let gap = |i: usize| {
            let (above, below) = (&self.blocks[i], &self.blocks[i + 1]);
            let gap = above.flow.rows[above.flow.rows.len() - 1] - below.flow.rows[0];
            gap / self.breaks(below.lines.start).max(1) as f64
        };
        match block {
            b if b + 1 < self.blocks.len() => gap(b),
            0 => self.leading,
            b => gap(b - 1),
        }
    }

    /// The items as they are now, with the new ones.
    fn groups(&self, words: &[Vec<Word>], changed: &[bool]) -> Vec<Group> {
        // Without the line break in front, an item goes on with the one above. So
        // does text that is now outside of the list, until it is split off.
        let mut joined: Vec<Range<usize>> = vec![];
        for (i, b) in self.blocks.iter().enumerate() {
            let mut in_front = None;
            for w in b.lines.clone().flat_map(|l| &words[l]) {
                in_front = Some(w.joint).filter(|j| j.is_break()).or(in_front);
                if w.x1 > w.x0 {
                    break;
                }
            }
            let begins = in_front.is_some_and(|j| j != Joint::Outer);
            match joined.last_mut() {
                Some(g) if !begins => g.end = i + 1,
                _ => joined.push(i..i + 1),
            }
        }
        let mut out = vec![];
        for blocks in joined {
            let flow = &self.blocks[blocks.start].flow;
            let flow = Flow { lines: vec![], joins: vec![], rows: vec![], starts: vec![], ..flow.clone() };
            let (places, words_of, heights, changed_lines) = (vec![], vec![], vec![], vec![]);
            let (block, is_typed, gap) = (blocks.start, false, None);
            let mut g = Group { flow, places, words: words_of, heights, changed: changed_lines, block, is_typed, gap };
            for (i, b) in self.blocks[blocks].iter().enumerate() {
                let is_joined = i > 0;
                let drop = if is_joined { g.flow.rows[g.flow.rows.len() - 1] - g.flow.leading - b.flow.rows[0] } else { 0.0 };
                for (n, y) in b.flow.rows.iter().enumerate() {
                    let line = b.lines.start + b.has_mark as usize + n;
                    // A bullet together with the text beside it.
                    let own = if n == 0 { b.lines.start..line + 1 } else { line..line + 1 };
                    g.changed.push(own.clone().any(|l| changed[l]) || is_joined && n == 0);
                    let places: Vec<WordAt> = own.flat_map(|l| (0..words[l].len()).map(move |w| (l, w))).collect();
                    g.words.push(places.iter().map(|(l, w)| words[*l][*w]).collect());
                    g.places.push(places);
                    g.heights.push(*y);
                    g.flow.rows.push(y + drop);
                    g.flow.starts.push(if is_joined && n == 0 { g.flow.left } else { b.flow.starts[n] });
                }
                g.flow.joins.extend(is_joined.then_some(Join::Space));
                g.flow.joins.extend(&b.flow.joins);
            }
            while let Some(below) = g.split() {
                out.push(std::mem::replace(&mut g, below));
            }
            out.push(g);
        }
        out
    }

    /// Whether a word may have to be broken between any two letters, because it is longer
    /// than a line or could be longer than its cell. Numbers in a cell stay whole as long
    /// as nothing is too far right.
    pub fn is_long(&self, nth: usize, word: &Word, has_letters: bool) -> bool {
        let starts = self.starts.iter().chain(self.blocks.iter().map(|b| &b.text));
        let left = starts.copied().fold(self.left, f64::max);
        let is_too_far = word.x1 + self.shift > self.limit;
        !self.columns_of(nth).is_empty() && (has_letters || is_too_far) || word.x1 - word.x0 > self.limit + self.spare - left
    }

    /// The words that fit between `start` and `limit`: where each of them goes, and whether
    /// the gap in front may be stretched. Also returns where they end.
    fn fill_row(&self, words: &[Vec<Word>], all: &[WordAt], start: f64, limit: f64) -> (Vec<(f64, bool)>, f64) {
        let mut row: Vec<(f64, bool)> = vec![];
        let mut end = start;
        // Where the line could be broken last: number of words and their end.
        let mut fits = (0, start);
        for &(s, w) in all {
            let word = words[s][w];
            let joint = if row.is_empty() { Joint::Glued } else { word.joint };
            let gap = match joint {
                Joint::Break | Joint::Item | Joint::Outer | Joint::Column(_) => break,
                Joint::Glued => 0.0,
                Joint::Hyphen(width) => -width,
                Joint::Space if w == 0 => self.space,
                Joint::Space => word.x0 - words[s][w - 1].x1,
            };
            // Wider gaps are tabs or columns. The place of a text behind a
            // bullet is fixed as well.
            let is_place = word.x1 <= word.x0;
            let normal = joint == Joint::Space && !is_place && !self.is_wide(gap);
            let gap = if self.justified && normal { self.space } else { gap };
            if joint != Joint::Glued {
                fits = (row.len(), end);
            }
            let x = end + gap;
            if x + word.x1 - word.x0 > limit {
                if fits.0 > 0 {
                    row.truncate(fits.0);
                    end = fits.1;
                    break;
                }
                // The line has nothing but the start of a very long word.
                if joint == Joint::Glued && !row.is_empty() {
                    break;
                }
            }
            row.push((x, normal));
            end = x + word.x1 - word.x0;
        }
        (row, end)
    }

    /// Break the text in front of the `last` column of a table row. Every cell goes on
    /// below itself, so that the other columns stay where they are. Only what cannot be
    /// broken pushes them along. Returns how far the words move, how many lines there are
    /// below the first one, and where the last column starts.
    fn arrange_cells(&self, words: &[Vec<Word>], last: usize) -> (Vec<Shift>, usize, f64) {
        let round = |v: f64| (v * 1e6).round() / 1e6;
        let start_of = |word: usize, free: f64| (words[0][word].place() + self.shift).max(free);
        let mut moves: Vec<Shift> = vec![];
        let (mut below, mut free) = (0, f64::MIN);
        for to in 1..=last {
            let Joint::Column(next) = words[0][to].joint else { continue };
            let from = moves.len();
            let cell: Vec<WordAt> = (from..to).map(|w| (0, w)).collect();
            let start = start_of(from, free);
            let edge = |gap: f64| (next + self.shift - gap).max(start + LEAST_CELL * self.size);
            // The gap has to stay wide, or nobody could tell any more that it is one.
            let gap = least_gap(self.space, self.size);
            let one_line = edge(gap - 0.001 * self.size);
            let is_one_line = self.fill_row(words, &cell, start, one_line).0.len() == cell.len();
            // The lines of a cell are a text of their own, so the next column is not close.
            let edge = if is_one_line { one_line } else { edge(gap.max(1.05 * self.size)) };
            // The cell can begin with an empty line.
            for r in words[0][from].joint.is_break() as usize.. {
                let rest = &cell[moves.len() - from..];
                if rest.is_empty() {
                    break;
                }
                let (row, end) = self.fill_row(words, rest, start, edge);
                let down = round(r as f64 * self.leading);
                moves.extend(row.iter().zip(rest).map(|((x, _), (_, w))| (round(x - words[0][*w].x0), -down)));
                (below, free) = (below.max(r), free.max(end + self.space));
            }
        }
        (moves, below, start_of(last, free))
    }

    /// Whether these words fit in one line only because of their narrow spaces.
    fn is_squeezed(&self, words: &[Vec<Word>], line: &[WordAt], start: f64) -> bool {
        let line: Vec<Word> = line.iter().map(|&(s, w)| words[s][w]).collect();
        let (Some(first), Some(last)) = (line.first(), line.last()) else { return false };
        if line[1..].iter().any(|w| w.joint.is_break()) || (first.x0 - start).abs() > 1e-6 {
            return false;
        }
        let gaps = line.windows(2).filter(|w| w[1].joint == Joint::Space).map(|w| w[1].x0 - w[0].x1);
        let missing: f64 = gaps.map(|g| (self.space - g).max(0.0)).sum();
        let slack = 0.05 * self.size;
        last.x1 <= self.limit + slack && last.x1 + missing > self.limit + slack
    }

    fn arrange_lines(&self, words: &[Vec<Word>], changed: &[bool]) -> (Vec<Vec<Shift>>, Vec<WordAt>) {
        let mut moves: Vec<Vec<Shift>> = words.iter().map(|w| vec![(0.0, 0.0); w.len()]).collect();
        let mut hidden = vec![];
        let slack = 0.05 * self.size;
        let all: Vec<WordAt> =
            words.iter().enumerate().flat_map(|(s, w)| (0..w.len()).map(move |i| (s, i))).collect();
        // In the row of a table, only the text of the last column goes on in the lines below.
        let columns = words.first().filter(|_| changed[0]).into_iter().flatten().enumerate();
        let last_column = columns.filter(|(_, w)| matches!(w.joint, Joint::Column(_))).map(|(i, _)| i).last();
        let cells = last_column.filter(|i| *i > 0).map(|i| self.arrange_cells(words, i));
        let drop = cells.as_ref().map_or(0.0, |(_, below, _)| *below as f64 * self.leading);
        // The lines, and the empty ones above them.
        let mut rows: Vec<Row> = vec![];
        let mut row_of: Vec<usize> = vec![];
        for (s, (y, start)) in self.rows.iter().zip(&self.starts).enumerate() {
            let breaks = self.breaks(s).max(1);
            let drop = if s > 0 { drop } else { 0.0 };
            for k in 1..breaks {
                let above = self.rows[s - 1];
                let y = above + (y - above) * k as f64 / breaks as f64 - drop;
                rows.push(Row { y, start: *start, changed: changed[s - 1] || changed[s] || drop > 0.0 });
            }
            // Empty words in front belong to the empty lines.
            let is_empty = |w: &Word| w.joint.is_break() && w.x1 <= w.x0;
            let empty = words[s].iter().position(|w| !is_empty(w)).unwrap_or(words[s].len());
            row_of.extend((0..words[s].len()).map(|w| rows.len() - empty.saturating_sub(w).min(breaks - 1)));
            rows.push(Row { y: *y - drop, start: *start, changed: changed[s] || drop > 0.0 });
            // They have no letters, so nothing else says where they are.
            let first = row_of.len() - words[s].len();
            for (m, row) in moves[s].iter_mut().zip(&row_of[first..]).take(empty) {
                *m = (self.shift, rows[*row].y - y);
            }
        }
        let count = rows.len();
        let mut next = 0;
        if let Some((shifts, ..)) = &cells {
            next = shifts.len();
            moves[0][..next].copy_from_slice(shifts);
        }
        for r in 0.. {
            if next == all.len() {
                break;
            }
            let is_break = |i: usize| all.get(i).is_some_and(|&(s, w)| words[s][w].joint.is_break());
            // The text begins with an empty line.
            if r == 0 && next == 0 && is_break(0) {
                continue;
            }
            let own = row_of.partition_point(|at| *at < r)..row_of.partition_point(|at| *at <= r);
            // Nothing from the lines above got into this one, or out of it.
            let in_place = r < count && next == own.start;
            if in_place && !rows[r].changed {
                next = own.end;
                continue;
            }
            // Only in a paragraph that is edited as a whole, words also move up.
            let stop = if self.whole || r >= count { all.len() } else { own.end };
            if next == stop {
                continue;
            }
            let start = rows.get(r).map_or(self.left, |row| row.start);
            let start = match &cells {
                Some((.., last)) if r == 0 => *last,
                // The cells in front of the first word may be empty now.
                _ if r == 0 => words[0].first().map_or(start, |w| w.place() + self.shift),
                _ => start,
            };
            // In justified text, a line can be so full that its spaces got
            // narrower. It stays like that as long as it fits.
            if in_place && self.justified && self.is_squeezed(words, &all[next..own.end], start) {
                next = own.end;
                continue;
            }
            let (row, end) = self.fill_row(words, &all[next..stop], start, self.limit + slack);
            let from = next;
            next += row.len();
            let is_last = next == all.len();
            let starts_right = (words[all[from].0][all[from].1].x0 - start).abs() < 1e-6;
            if in_place && next == own.end && starts_right && drop == 0.0 && (is_last || !self.justified) {
                continue;
            }
            let gaps = row.iter().filter(|(_, g)| *g).count();
            let extra = (self.limit - end) / gaps.max(1) as f64;
            let is_full = !is_last && !is_break(next);
            let stretch = if self.justified && is_full && (0.0..0.6 * self.size).contains(&extra) { extra } else { 0.0 };
            let y = match rows.get(r) {
                Some(row) => row.y,
                None => {
                    let above = rows[count - 1].y - if count == 1 { drop } else { 0.0 };
                    above - (r + 1 - count) as f64 * self.leading
                }
            };
            let mut along = 0.0;
            for (i, (x, gap)) in row.into_iter().enumerate() {
                along += if gap { stretch } else { 0.0 };
                let (s, w) = all[from + i];
                // Rounded, so that words with the same way to go stay together.
                let round = |v: f64| (v * 1e6).round() / 1e6;
                moves[s][w] = (round(x + along - words[s][w].x0), round(y - self.rows[s]));
                if i > 0 && matches!(words[s][w].joint, Joint::Hyphen(width) if width > 0.0) {
                    hidden.push(all[from + i - 1]);
                }
            }
        }
        (moves, hidden)
    }
}

/// The number of a footnote, "™" and the like.
fn is_raised(l: &Seen, size: f64) -> bool {
    l.size < 0.8 * size && l.right - l.left < 2.0 * size
}

/// Whether a line is the bullet of another one. It often is a text of its own.
fn is_bullet_of(scene: &Scene, bullet: &Seen, line: &Seen) -> bool {
    let gap = (line.left - bullet.right) / line.size;
    let is_beside = (bullet.y - line.y).abs() < 0.5 * line.size && (0.0..5.0).contains(&gap);
    is_beside && scene.facts()[bullet.line].is_like_bullet
}

/// Whether a line is nothing but a bullet, and not just any single letter.
fn is_mark(scene: &Scene, line: usize) -> bool {
    let text = scene.text(line, 0..scene.lines[line].units.len());
    let has_symbols = scene.fonts[scene.run_of(line, &(0..1)).font].has_symbols();
    // Word uses an "o" for the second level.
    is_bullet(text.trim()) || text.trim().chars().count() == 1 && (has_symbols || ["o", UNKNOWN].contains(&text.trim()))
}

/// Whether a line begins with the font and color the one above ends with.
fn looks_alike(scene: &Scene, upper: usize, lower: usize) -> bool {
    let ends = |line: usize| {
        let mut letters = scene.lines[line].units.iter().enumerate().filter(|(_, u)| !u.is_space()).map(|(i, _)| i);
        letters.next().map(|first| (first, letters.next_back().unwrap_or(first)))
    };
    let (Some((_, last)), Some((first, _))) = (ends(upper), ends(lower)) else { return false };
    let (a, b) = (scene.run_of(upper, &(last..last + 1)), scene.run_of(lower, &(first..first + 1)));
    a.color == b.color && scene.fonts[a.font].name == scene.fonts[b.font].name
}

/// Size of most of the text. The number of an item can be larger or smaller.
fn text_size(scene: &Scene, line: &Line) -> f64 {
    let measure = |r: &usize| {
        let run = &scene.runs[*r];
        (run.visible_width(&scene.fonts) * run.scale(), run.visible_size())
    };
    let runs: Vec<(f64, f64)> = line.runs.iter().map(measure).collect();
    let width_of = |size: f64| runs.iter().filter(|r| (r.1 - size).abs() < 0.1).map(|r| r.0).sum::<f64>();
    runs.iter().map(|r| r.1).max_by(|a, b| width_of(*a).total_cmp(&width_of(*b))).unwrap_or(line.size)
}

/// Whether an item of a list begins with a line.
fn starts_item(scene: &Scene, line: usize) -> bool {
    scene.facts()[line].starts_item
}

/// Whether a line begins like an item. What is around it does not matter.
fn looks_like_item(scene: &Scene, line: usize) -> bool {
    let words = word_ranges(&scene.lines[line]);
    words.len() > 1 && is_bullet(&scene.text(line, words[0].clone()))
}

/// Whether a line that begins like an item only goes on with the sentence above,
/// as in "until the | 3. of May" or "(last year: | 64). This".
fn goes_on_from_above(scene: &Scene, line: usize) -> bool {
    let Some(above) = line_above(scene, line).filter(|_| scene.breaks(line) == 0) else { return false };
    // In a box, a line without a typed break was only wrapped.
    let id = |line: usize| scene.text_box(line).map(|b| b.id);
    if id(line).is_some() && id(line) == id(above) {
        return true;
    }

    let (own, upper) = (&scene.lines[line], &scene.lines[above]);
    let Some(inverse) = own.frame.invert() else { return false };
    let place = |l: &Line| inverse.apply((l.frame.e, l.frame.f));
    let (size, words) = (own.size, word_ranges(own));
    let ((left, end), right) = (own.extent(&words[0]), own.extent(&visible_units(own)).1);
    let (x, y) = place(upper);
    let (from, to) = upper.extent(&visible_units(upper));
    let (from, to) = (x + from, x + to);
    let is_near = y < CLOSE * size && (-3.0..4.0).contains(&((from - left) / size));
    // The text of an item often has a place of its own.
    let has_tab = own.extent(&words[1]).0 - end > size;
    if !is_near || has_tab || (upper.size / size - 1.0).abs() > 0.08 || !looks_alike(scene, above, line) {
        return false;
    }

    let bullet = scene.text(line, words[0].clone());
    let text = scene.text(above, visible_units(upper));
    let is_open = text.rfind('(').is_some_and(|at| !text[at..].contains(')'));
    let closes = is_open && bullet.trim_end_matches('.').ends_with(')') && !bullet.contains('(');
    // "z." and "B."
    let is_initial = |w: &str| w.len() == 2 && w.starts_with(|c: char| c.is_ascii_alphabetic()) && w.ends_with('.');
    let is_divided = is_initial(&bullet) && text.split_whitespace().next_back().is_some_and(is_initial);
    let ends_sentence = text.trim_end_matches(['"', '“', '”', '»', '«', ')']).ends_with(['.', ':', ';', '!', '?']);
    let is_long = to - from > 12.0 * size && to - from.min(left) > 0.7 * (to.max(right) - from.min(left));
    let is_dash = || {
        let goes_on = scene.text(line, words[1].clone()).starts_with(char::is_lowercase) && !text.ends_with(',');
        ["-", "–", "—"].contains(&bullet.as_str()) && goes_on
    };
    let is_wrapped = is_long && (!ends_sentence || is_divided) && (Number::of(&bullet).is_some() || is_dash());
    if !closes && !is_wrapped {
        return false;
    }
    // A list has more items. In "8. a.", there are two at once.
    let is_next = |l: &Line, i: usize, word: Range<usize>| {
        let is_below = (place(l).0 + l.extent(&word).0 - left).abs() < size;
        let word = scene.text(i, word);
        is_below && is_bullet(&word) && Number::are_neighbors(&word, &bullet)
    };
    let mut others = scene.lines.iter().enumerate().filter(|(i, _)| *i != line);
    !others.any(|(i, l)| word_ranges(l).into_iter().take(2).any(|w| is_next(l, i, w)))
}

fn starts_lower(scene: &Scene, line: usize) -> bool {
    let first = scene.lines[line].units.iter().find(|u| !u.is_space());
    first.is_some_and(|u| u.text.starts_with(char::is_lowercase))
}

fn ends_sentence(scene: &Scene, line: usize) -> bool {
    scene.text(line, visible_units(&scene.lines[line])).ends_with(['.', ':', ';', '!', '?'])
}

fn has_letters(scene: &Scene, line: usize) -> bool {
    scene.lines[line].units.iter().any(|u| u.text.contains(char::is_alphabetic))
}

/// The rows of a table, seen from one of its columns. The first column shows where they
/// begin: below that, the other cells can have more lines.
struct Rows {
    /// Baselines of the first line of every row, from top to bottom.
    starts: Vec<f64>,
    /// Baselines of the lines in the own column.
    own: Vec<f64>,
    size: f64,
}

impl Rows {
    /// Returns nothing if this is not clearly a table: it needs three rows, and three
    /// columns with a narrow one in front. Other text can have columns, too.
    fn around(scene: &Scene, seen: &[Seen], me: &Seen, size: f64) -> Option<Rows> {
        let is_own = |l: &&Seen| (l.left - me.left).abs() < 0.6 * size;
        let own: Vec<f64> = seen.iter().filter(is_own).map(|l| l.y).collect();
        let mut before: Vec<&Seen> = seen.iter().filter(|l| l.right < me.left && l.left < me.left - size).collect();
        before.sort_by(|a, b| a.left.total_cmp(&b.left));
        let is_narrow = |column: &&[&Seen]| {
            let narrow = column.iter().filter(|l| l.right - l.left < 12.0 * size).count();
            narrow >= 3 && 5 * narrow >= 4 * column.len()
        };
        let mut column = before.chunk_by(|a, b| b.left - a.left < 0.3 * size).find(is_narrow)?.to_vec();
        column.sort_by(|a, b| b.y.total_cmp(&a.y));
        // Text in the first column can be wrapped as well, but the number of a row is not.
        let is_number = |l: &Seen| {
            let text = scene.text(l.line, 0..scene.lines[l.line].units.len());
            text.trim().trim_end_matches(['.', ')']).parse::<u32>().is_ok()
        };
        let is_start = |i: &usize| *i == 0 || column[i - 1].y - column[*i].y > 1.35 * size || is_number(column[*i]);
        let starts: Vec<f64> = (0..column.len()).filter(is_start).map(|i| column[i].y).collect();
        let rows = Rows { starts, own, size };
        let has_third = |y: f64| seen.iter().any(|l| rows.is_at(l.y, y) && !is_own(&l) && l.left > column[0].left + size);
        let full = rows.starts.iter().filter(|y| rows.has_own(**y) && has_third(**y)).count();
        (full >= 3).then_some(rows)
    }

    fn is_at(&self, a: f64, b: f64) -> bool {
        (a - b).abs() < 0.5 * self.size
    }

    fn has_own(&self, y: f64) -> bool {
        self.own.iter().any(|own| self.is_at(*own, y))
    }

    /// The number of the row at this height, or 0 above the table.
    fn row_at(&self, y: f64) -> usize {
        self.starts.iter().filter(|start| **start > y - 0.5 * self.size).count()
    }

    /// Whether two lines are in one cell. Its text has to begin at the top of the row: in
    /// the middle, the first column does not show where the row begins.
    fn is_one_cell(&self, upper: &Seen, lower: &Seen) -> bool {
        let row = self.row_at(lower.y);
        let is_same = row > 0 && row == self.row_at(upper.y);
        is_same && upper.y - lower.y < CLOSE * self.size && self.has_own(self.starts[row - 1])
    }

    /// Whether the lower line is in another row, and text begins at the top of both.
    fn are_apart(&self, upper: &Seen, lower: &Seen) -> bool {
        let row = self.row_at(lower.y);
        row != self.row_at(upper.y) && self.is_at(self.starts[row - 1], lower.y)
    }
}

/// The lines around one that could be one text with it, going by their left edge
/// and spacing. In what follows, `upper` and `lower` are two of them next to each
/// other.
struct Surroundings<'a> {
    scene: &'a Scene,
    /// All lines of the page with this direction.
    seen: &'a [Seen],
    own: &'a Seen,
    /// From top to bottom, with the own one. Only the first one can have a bullet.
    lines: Vec<&'a Seen>,
    /// The distance between them.
    leading: Option<f64>,
    /// Font size and width of a space in the own line.
    size: f64,
    space: f64,
    /// Where the first of them starts, and where the last one ends.
    left: f64,
    right: f64,
    /// They show that text was wrapped here.
    is_paragraph: bool,
    /// If they are in a table.
    rows: Option<Rows>,
}

impl<'a> Surroundings<'a> {
    fn of(scene: &'a Scene, seen: &'a [Seen], me: usize, (size, space): (f64, f64)) -> Self {
        let own = &seen[me];
        let (mut lines, mut leading) = lines_around(seen, me, size, false);
        // The text above an item can be closer than its own second line.
        if own.bullet.is_some() && lines.len() == 1 {
            let (below, gap) = lines_around(seen, me, size, true);
            if below.get(1).is_some_and(|k| starts_lower(scene, seen[*k].line)) && !ends_sentence(scene, own.line) {
                (lines, leading) = (below, gap);
            }
        }
        let mut lines: Vec<&Seen> = lines.into_iter().map(|i| &seen[i]).collect();
        let rows = if lines.len() > 1 { Rows::around(scene, seen, own, size) } else { None };
        if let Some(rows) = &rows {
            // Only the own cell, and what was typed there.
            let is_apart = |w: &[&Seen]| w[1].breaks == 0 && !scene.continues_word(w[1].line) && rows.are_apart(w[0], w[1]);
            let cells = lines.chunk_by(|a, b| !is_apart(&[*a, *b]));
            let cell = cells.into_iter().find(|c| c.iter().any(|l| l.line == own.line)).map(<[_]>::to_vec);
            lines = cell.unwrap_or(lines);
            if lines.len() == 1 {
                leading = None;
            }
        }
        let left = lines.iter().map(|l| l.left).fold(f64::MAX, f64::min);
        let right = lines.iter().map(|l| l.right).fold(f64::MIN, f64::max);
        let mut around = Surroundings { scene, seen, own, lines, leading, size, space, left, right, is_paragraph: false, rows };
        around.is_paragraph = around.lines.windows(2).any(|w| around.shows_paragraph(w[0], w[1]));
        around
    }

    /// Where the own line is among them.
    fn at(&self) -> usize {
        self.lines.iter().position(|l| l.line == self.own.line).expect("a line is one of those around it")
    }

    /// The first line of the text the own one belongs to.
    fn first(&self) -> &'a Seen {
        let above = self.lines[..=self.at()].windows(2).rev().take_while(|w| self.belong_together(w[0], w[1]));
        above.last().map_or(self.own, |w| w[0])
    }

    /// The lines below that belong to the same text, each one behind the line above it.
    fn below(&self) -> impl Iterator<Item = (&'a Seen, &'a Seen)> {
        let pairs = self.lines[self.at()..].windows(2).map(|w| (w[0], w[1]));
        pairs.take_while(|(upper, lower)| self.belong_together(upper, lower))
    }

    fn width(&self) -> f64 {
        self.right - self.left
    }

    /// How much of the width a line needs.
    fn length(&self, l: &Seen) -> f64 {
        l.right - self.left
    }

    /// Numbers in a narrow column are cells of a table.
    fn is_wide(&self) -> bool {
        self.width() > 12.0 * self.size
    }

    /// The lines are so far apart that more has to speak for one text.
    fn is_far(&self) -> bool {
        self.leading.is_some_and(|l| l > CLOSE * self.size)
    }

    /// The columns of a table are in the line.
    fn is_row(&self, l: &Seen) -> bool {
        self.scene.facts()[l.line].is_row
    }

    /// Whether this is all the text at its height, and not in a table.
    fn is_plain(&self, l: &Seen) -> bool {
        !self.is_row(l) && is_alone(self.scene, self.seen, l)
    }

    /// Whether the next word did not fit any more in front of an edge.
    fn is_full(&self, upper: &Seen, lower: &Seen, edge: f64) -> bool {
        upper.right + self.space + lower.first_word > edge - 0.05 * self.size
    }

    /// Whether text was only wrapped between two lines.
    fn is_wrapped(&self, upper: &Seen, lower: &Seen) -> bool {
        // Rows end at the same edge without being full.
        let can_be_text = |l: &Seen| (self.is_wide() || has_letters(self.scene, l.line)) && !self.is_row(l);
        let is_full = self.is_full(upper, lower, self.right) && can_be_text(upper) && can_be_text(lower);
        lower.breaks == 0 && (is_full || self.is_unfinished(upper, lower)) && !self.are_entries(upper, lower)
    }

    /// Whether these are two mail addresses. Each one is a text of its own.
    fn are_entries(&self, upper: &Seen, lower: &Seen) -> bool {
        let text = |l: &Seen| self.scene.text(l.line, 0..self.scene.lines[l.line].units.len());
        addresses::are_entries(&text(upper), &text(lower))
    }

    /// Whether the lower line begins in the middle of a word.
    fn continues_word(&self, upper: &Seen, lower: &Seen) -> bool {
        self.scene.continues_word(lower.line) || !self.is_far() && is_divided_address(self.scene, upper.line, lower.line)
    }

    /// Whether a sentence clearly goes on, although the line is not quite full.
    fn is_unfinished(&self, upper: &Seen, lower: &Seen) -> bool {
        let is_long = self.is_wide() && self.length(upper) > 0.7 * self.width();
        let goes_on = is_long && starts_lower(self.scene, lower.line) && !ends_sentence(self.scene, upper.line);
        goes_on && self.is_plain(upper) && self.is_plain(lower)
    }

    /// Whether two lines show that all of them are a paragraph. In a list of short
    /// entries, text also seems to be wrapped behind the widest one.
    fn shows_paragraph(&self, upper: &Seen, lower: &Seen) -> bool {
        if !self.is_wrapped(upper, lower) {
            return false;
        }
        let em = self.width() / self.size;
        let text = |l: &Seen| self.scene.text(l.line, 0..self.scene.lines[l.line].units.len());
        let is_long = if self.is_far() {
            em > 22.0 && !text(upper).trim_end().ends_with(['.', ':', '!', '?'])
        } else {
            em > 22.0 || em > 12.0 && upper.right < self.right - 0.05 * self.size
        };
        is_long || starts_lower(self.scene, lower.line)
    }

    /// Whether the lower line looks the same and nothing sets it apart: no larger
    /// gap, no indent. Every row of a table is a text of its own.
    fn fits_below(&self, upper: &Seen, lower: &Seen) -> bool {
        let is_close = !self.is_far() && self.leading.is_some_and(|l| upper.y - lower.y < 1.04 * l);
        let is_aligned = (upper.left - lower.left).abs() < 0.1 * self.size;
        is_close && is_aligned && self.is_plain(upper) && self.is_plain(lower) && looks_alike(self.scene, upper.line, lower.line)
    }

    /// Whether a line of a paragraph ends early, and the paragraph still goes on.
    fn is_broken(&self, upper: &Seen, lower: &Seen) -> bool {
        let is_title = self.lines[0].line == upper.line && self.length(upper) < 0.6 * self.width();
        // Text below a bullet that is in the line has another left edge, so
        // what comes after a complete item is something else.
        let is_whole_item = upper.bullet.is_some_and(|x| x >= upper.left) && ends_sentence(self.scene, upper.line);
        self.is_wide() && !is_title && !is_whole_item && self.fits_below(upper, lower)
    }

    /// Short lines below each other, such as an address or a list without bullets.
    /// None of them is full, and each one stays a line of its own.
    fn is_stacked(&self, upper: &Seen, lower: &Seen) -> bool {
        let has_box = upper.text_box.is_some() || lower.text_box.is_some();
        let have_letters = has_letters(self.scene, upper.line) && has_letters(self.scene, lower.line);
        !self.is_paragraph && !has_box && upper.bullet.is_none() && have_letters && self.fits_below(upper, lower)
    }

    /// Whether a line below a box belongs to it. Something else may have written it
    /// again, without the box. Then it had to be a new line.
    fn lost_its_box(&self, upper: &Seen, lower: &Seen) -> bool {
        let width = self.scene.box_width(upper.line).unwrap_or(f64::MAX);
        let is_indented = (upper.left - lower.left).abs() > 0.1 * self.size;
        let is_next = self.is_full(upper, lower, self.left + width) && !self.is_far() && !is_indented;
        is_next && looks_alike(self.scene, upper.line, lower.line)
    }

    fn belong_together(&self, upper: &Seen, lower: &Seen) -> bool {
        match (upper.text_box, lower.text_box) {
            (None, None) => {}
            (Some(_), None) => return self.lost_its_box(upper, lower),
            (a, b) => return a == b,
        }
        // Lines that were typed below each other also belong together.
        let is_same_word = !self.is_row(upper) && self.continues_word(upper, lower);
        let is_in_paragraph = || self.is_paragraph && (self.is_wrapped(upper, lower) || self.is_broken(upper, lower));
        let is_one_cell = || self.rows.as_ref().is_some_and(|r| r.is_one_cell(upper, lower)) && !self.are_entries(upper, lower);
        lower.breaks > 0 || is_same_word || is_one_cell() || is_in_paragraph() || self.is_stacked(upper, lower)
    }

    /// How a line goes on in the next one of the same text.
    fn join(&self, upper: &Seen, lower: &Seen) -> Join {
        if lower.breaks > 0 {
            return Join::Broken(lower.breaks);
        }
        // A sentence that goes on was only wrapped a little early.
        let ends_early = || {
            let is_short = ends_sentence(self.scene, upper.line) || self.length(upper) < 0.7 * self.width();
            self.is_stacked(upper, lower) || !self.is_wrapped(upper, lower) && is_short
        };
        if lower.text_box.is_some() || self.continues_word(upper, lower) || !ends_early() {
            join(self.scene, upper.line, lower.line)
        } else {
            Join::Broken(1)
        }
    }

    /// Whether both edges of a paragraph are straight.
    fn is_justified(&self) -> bool {
        let is_full = |l: &&&Seen| (l.right - self.right).abs() < 0.12 * self.size;
        let full: Vec<&&Seen> = self.lines.iter().filter(is_full).collect();
        let space = space_width(self.scene, &self.scene.lines[self.own.line]);
        let is_stretched = |l: &Seen| {
            let gaps = gaps_of(&self.scene.lines[l.line]);
            let sum: f64 = gaps.iter().map(|(_, gap)| gap).sum();
            space.is_some_and(|s| gaps.len() > 1 && sum / gaps.len() as f64 > 1.08 * s)
        };
        // Lines of a narrow box can be equally long by chance.
        full.len() > 2 && self.own.text_box.is_none() || full.iter().any(|l| is_stretched(l))
    }

    /// How far a single line may go: like the other text of the page, or with the
    /// same margin as on the left.
    fn usual_limit(&self) -> f64 {
        let own = self.own;
        let (from, to) = page_extent(self.scene, &self.scene.lines[own.line].frame);
        let others = self.seen.iter().map(|s| s.right).filter(|r| *r <= to).fold(f64::MIN, f64::max);
        let mirrored = to - (own.left - from).clamp(LEAST_MARGIN, 72.0);
        let limit = if others - own.left > 0.5 * (to - from) { others } else { mirrored };
        limit.max((own.left + 8.0 * self.size).min(to))
    }

    /// Where the next column or table cell starts that is beside one of the `rows`.
    fn next_column(&self, rows: &[f64]) -> Option<f64> {
        let (own, size) = (self.own, self.size);
        let is_beside = |s: &&Seen| rows.iter().any(|y| (-1.3 * size..0.8 * size).contains(&(s.y - y)));
        let behind = self.seen.iter().filter(|s| s.left > own.right - 0.1 * size && s.line != own.line);
        let column = behind.filter(is_beside).map(|s| s.left).reduce(f64::min)?;
        // In front of a column that is so close, as behind the number of a row, every letter
        // would get a line of its own. Then it is better if the text runs into it.
        let is_too_close = column - COLUMN_GAP * size < own.left + LEAST_CELL * size;
        (!is_too_close).then_some(column)
    }
}

/// Lines with the same left edge and spacing around `me`, from top to bottom,
/// and the distance between them. Only the first one can have a bullet. With
/// `is_first`, nothing above counts.
fn lines_around(seen: &[Seen], me: usize, size: f64, is_first: bool) -> (Vec<usize>, Option<f64>) {
    let marks = marks_of(seen);
    let closest = |i: usize, up: f64, aside: f64, fits: &dyn Fn(usize) -> bool| {
        let a = &seen[i];
        let shares_column = |b: &Seen| {
            b.left < a.right + aside && b.right > a.left - aside && !is_raised(b, size) && !marks.contains(&b.line)
        };
        let near = seen.iter().enumerate().map(|(k, b)| (k, (b.y - a.y) * up)).filter(|(_, d)| *d > 0.4 * size);
        // `fits` can take long, so it comes last.
        near.filter(|(k, _)| shares_column(&seen[*k]) && fits(*k)).min_by(|a, b| a.1.total_cmp(&b.1))
    };
    // A typed line knows that it belongs to one above, even if something else
    // got in between. A single letter may be left of an indented line.
    let aside = 3.0 * size;
    let origin = |i: usize| closest(i, 1.0, aside, &|k| seen[k].alike);
    let continues = |k: usize, i: usize| seen[k].breaks > 0 && origin(k).is_some_and(|(above, _)| above == i);
    // The closest line above (1.0) or below (-1.0) that shares the column.
    let neighbor = |i: usize, up: f64| -> Option<(usize, f64)> {
        let a = &seen[i];
        let (k, d) = if up > 0.0 && a.breaks > 0 {
            origin(i)
        } else if up > 0.0 {
            closest(i, up, 0.0, &|_| true)
        } else {
            let typed = closest(i, up, aside, &|k| seen[k].alike && continues(k, i));
            typed.or_else(|| closest(i, up, 0.0, &|_| true).filter(|(k, _)| seen[*k].breaks == 0))
        }?;
        let b = &seen[k];
        let (upper, lower) = if up > 0.0 { (b, a) } else { (a, b) };
        // Empty lines that were typed do not make the distance larger.
        let d = d / lower.breaks.max(1) as f64;
        // The first line of a paragraph may be indented, or stick out in a list. A
        // typed one can also be outside of the list.
        let indent = (upper.left - lower.left) / size;
        let is_in_column = lower.breaks > 0 || (-3.0..4.0).contains(&indent);
        (b.alike && d < FAR * size.max(b.size) && is_in_column).then_some((k, d))
    };
    let (above, below) = (neighbor(me, 1.0), neighbor(me, -1.0));
    let above = above.filter(|_| !is_first);
    let Some(leading) = [above, below].iter().flatten().map(|(_, d)| *d).reduce(f64::min) else {
        return (vec![me], None);
    };
    let mut out = vec![me];
    for up in [1.0, -1.0] {
        let mut at = me;
        while let Some((k, d)) = neighbor(at, up).filter(|(_, d)| *d < 1.15 * leading) {
            let (upper, lower) = if up > 0.0 { (k, at) } else { (at, k) };
            // Every item of a list is a block of its own.
            if seen[lower].bullet.is_some() {
                break;
            }
            let is_aligned = |a: usize, b: usize| (seen[a].left - seen[b].left).abs() < 0.6 * size;
            let aligned = seen[lower].breaks > 0 || is_aligned(upper, lower);
            // Text to the left of a bullet does not go on with the item, nor does
            // it with indented lines. Only a first line is indented alone.
            let is_indented = !aligned && seen[upper].left > seen[lower].left;
            let is_outside = seen[upper].bullet.is_some_and(|x| x - seen[lower].left > 0.6 * size);
            let has_more = || neighbor(upper, 1.0).is_some_and(|(k, d)| d < 1.15 * leading && is_aligned(k, upper));
            if is_indented && (is_outside || has_more()) {
                break;
            }
            debug_assert!(d > 0.0 && !out.contains(&k));
            if up > 0.0 {
                out.insert(0, k);
                // An indented line is the first one.
                if !aligned && seen[upper].breaks == 0 {
                    break;
                }
            } else {
                // Below the first line, everything starts at the same place.
                if !aligned && out.len() > 1 && seen[upper].breaks == 0 {
                    break;
                }
                out.push(k);
            }
            at = k;
        }
    }
    (out, Some(leading))
}

/// The word each piece of a run belongs to; spaces go with the word before.
pub fn word_of(words: &[Word], x: f64) -> usize {
    // A little in front of the word, so that rounding cannot tear it apart.
    let start = |i: usize| match words[i].joint {
        Joint::Break | Joint::Item | Joint::Outer | Joint::Glued => words[i].x0 - 0.01,
        _ => words[i].x0 - ((words[i].x0 - words[i - 1].x1) / 2.0).min(0.01),
    };
    (1..words.len()).rev().find(|i| x >= start(*i)).unwrap_or(0)
}

/// How text looks.
pub struct TextLook {
    /// Index into [`Scene::fonts`].
    pub font: usize,
    pub size: f64,
    pub color: Rgb,
}

/// How most letters of a line look.
pub fn look_of(scene: &Scene, line: usize) -> TextLook {
    let line = &scene.lines[line];
    let letters = |run: usize| {
        let is_letter = |u: &&Unit| u.text.contains(char::is_alphanumeric);
        line.units.iter().filter(is_letter).filter(|u| matches!(u.place, Place::InRun { run: r, .. } if r == run)).count()
    };
    // The first one of those with equally many.
    let most = (0..line.runs.len()).rev().max_by_key(|r| letters(*r)).unwrap_or(0);
    let run = &scene.runs[line.runs[most]];
    TextLook { font: run.font, size: line.size, color: run.color.unwrap_or_default() }
}

/// The last line of the text of a page, going by where it is. That is not the
/// number of the page or of a table, so it has some words if there are any.
pub fn last_line(scene: &Scene) -> Option<usize> {
    let to_view = scene.page_box.to_view();
    let words = |line: usize| {
        let l = &scene.lines[line];
        let is_word = |w: &Range<usize>| scene.text(line, w.clone()).chars().filter(|c| c.is_alphabetic()).count() > 1;
        word_ranges(l).iter().filter(|w| is_word(w)).count()
    };
    let is_upright = |l: &Line| {
        let m = l.frame.then(&to_view);
        m.a > 0.0 && m.b.abs() < 1e-3 * m.a
    };
    let height = |line: &usize| to_view.apply((scene.lines[*line].frame.e, scene.lines[*line].frame.f)).1;
    let lowest = |least: usize| {
        let lines = (0..scene.lines.len()).filter(|i| is_upright(&scene.lines[*i]) && words(*i) >= least);
        lines.max_by(|a, b| height(a).total_cmp(&height(b)))
    };
    lowest(3).or_else(|| lowest(1))
}

/// How most of the page's text looks.
pub fn usual_text(scene: &Scene) -> Option<TextLook> {
    let mut found: Vec<((usize, i64), usize, Rgb)> = vec![];
    for l in &scene.lines {
        for u in &l.units {
            let Place::InRun { run, .. } = u.place else { continue };
            let run = &scene.runs[l.runs[run]];
            let key = (run.font, (l.size * 10.0).round() as i64);
            match found.iter_mut().find(|(k, ..)| *k == key) {
                Some((_, n, _)) => *n += 1,
                None => found.push((key, 1, run.color.unwrap_or([0.0; 3]))),
            }
        }
    }
    let ((font, size), _, color) = found.into_iter().max_by_key(|(_, n, _)| *n)?;
    Some(TextLook { font, size: size as f64 / 10.0, color })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(rows: &[f64], limit: f64, justified: bool) -> Flow {
        let lines = (0..rows.len()).collect();
        let (joins, starts) = (vec![Join::Space; rows.len() - 1], vec![0.0; rows.len()]);
        let rows = rows.into();
        let (whole, first) = (false, 0);
        Flow { lines, whole, first, joins, rows, starts, limit, spare: 0.0, left: 0.0, shift: 0.0, leading: 12.0, justified, space: 3.0, size: 10.0, blocks: vec![], columns: vec![] }
    }

    /// Change the first line only.
    fn arrange(flow: Flow, words: &[Vec<Word>]) -> Vec<Vec<(f64, f64)>> {
        let changed: Vec<bool> = (0..words.len()).map(|i| i == 0).collect();
        flow.arrange(words, &changed).0
    }

    /// Words of the given widths with normal gaps.
    fn words(widths: &[f64]) -> Vec<Word> {
        let mut x = -3.0;
        widths.iter().map(|w| (x += 3.0, x, x += w, x)).map(|(_, x0, _, x1)| Word { x0, x1, joint: Joint::Space }).collect()
    }

    #[test]
    fn short_lines_stay_as_they_are() {
        let w = vec![words(&[20.0, 30.0]), words(&[10.0])];
        assert_eq!(arrange(flow(&[0.0, -12.0], 60.0, false), &w), [vec![(0.0, 0.0); 2], vec![(0.0, 0.0)]]);
        assert_eq!(arrange(flow(&[0.0], 5.0, false), &[words(&[90.0])]), [vec![(0.0, 0.0)]], "one long word");
        assert_eq!(arrange(flow(&[0.0], 5.0, false), &[vec![]]), [vec![]]);
    }

    #[test]
    fn a_word_longer_than_a_line_is_broken() {
        let mut w = words(&[10.0, 20.0]);
        for i in 0..3 {
            let x = 33.0 + 10.0 * i as f64;
            w.push(Word { x0: x, x1: x + 10.0, joint: Joint::Glued });
        }
        // It starts in a line of its own, and 20 + 10 fit.
        let moves = arrange(flow(&[0.0], 35.0, false), &[w]);
        assert_eq!(moves[0], [(0.0, 0.0), (-13.0, -12.0), (-13.0, -12.0), (-43.0, -24.0), (-43.0, -24.0)]);
    }

    #[test]
    fn long_lines_push_words_down_until_they_fit() {
        let w = vec![words(&[20.0, 30.0, 10.0]), words(&[40.0, 10.0])];
        let moves = arrange(flow(&[0.0, -12.0], 55.0, false), &w);
        assert_eq!(moves[0], [(0.0, 0.0), (0.0, 0.0), (-56.0, -12.0)]);
        // 10 + 3 + 40 fits, the last word starts a line of its own.
        assert_eq!(moves[1], [(13.0, 0.0), (-43.0, -12.0)]);
        // Several new lines from one long line.
        let moves = arrange(flow(&[0.0], 25.0, false), &[words(&[20.0, 20.0, 20.0])]);
        assert_eq!(moves[0], [(0.0, 0.0), (-23.0, -12.0), (-46.0, -24.0)]);
    }

    #[test]
    fn justified_lines_reach_the_edge_except_the_last() {
        let w = vec![words(&[20.0, 20.0, 20.0]), words(&[10.0])];
        let moves = arrange(flow(&[0.0, -12.0], 46.0, true), &w);
        assert_eq!(moves[0], [(0.0, 0.0), (3.0, 0.0), (-46.0, -12.0)]);
        assert_eq!(moves[1], [(23.0, 0.0)]);
    }

    #[test]
    fn a_squeezed_line_stays_as_long_as_it_fits() {
        // With normal spaces it would be 66 wide.
        let mut w = vec![words(&[20.0, 20.0, 20.0]), words(&[10.0])];
        for (i, word) in w[0].iter_mut().enumerate() {
            (word.x0, word.x1) = (word.x0 - i as f64, word.x1 - i as f64);
        }
        assert_eq!(arrange(flow(&[0.0, -12.0], 64.0, true), &w), [vec![(0.0, 0.0); 3], vec![(0.0, 0.0)]]);
        // Now it does not fit any more.
        assert_eq!(arrange(flow(&[0.0, -12.0], 60.0, true), &w)[0][2].1, -12.0);
    }

    #[test]
    fn numbers_of_items_go_on() {
        let next = |s: &str| Number::of(s).and_then(|n| n.next());
        assert_eq!(["1.", "(9)", "b)", "C."].map(|s| next(s).unwrap()), ["2.", "(10)", "c)", "D."]);
        assert_eq!(["z.", "-", "•"].map(next), [None, None, None]);
    }

    #[test]
    fn list_marks_are_recognized() {
        assert!(["•", "–", "▪", "➢", "\u{f0d8}", "3.", "12)", "a)", "(b)"].iter().all(|w| is_bullet(w)));
        assert!(!["A", "I", "Hello.", "2026.", "the", "42", "(a", "€", "&"].iter().any(|w| is_bullet(w)));
    }

    #[test]
    fn a_whole_paragraph_also_moves_words_up() {
        let whole = |limit| Flow { whole: true, ..flow(&[0.0, -12.0, -24.0], limit, false) };
        let w = vec![words(&[20.0]), words(&[20.0, 30.0]), words(&[10.0])];
        let (moves, _) = whole(55.0).arrange(&w, &[true, false, false]);
        assert_eq!(moves, [vec![(0.0, 0.0)], vec![(23.0, 12.0), (-23.0, 0.0)], vec![(33.0, 12.0)]]);
        // Lines above a change stay, even if there is room.
        let (moves, _) = whole(55.0).arrange(&w, &[false, false, true]);
        assert_eq!(moves.concat(), [(0.0, 0.0); 4]);
        // An empty line is filled from below.
        let w = vec![vec![], words(&[20.0]), vec![]];
        assert_eq!(whole(55.0).arrange(&w, &[true, false, false]).0[1], [(0.0, 12.0)]);
    }

    #[test]
    fn typed_breaks_start_a_new_line() {
        let broken = |widths: &[f64], at: &[usize]| {
            let mut w = words(widths);
            at.iter().for_each(|i| w[*i].joint = Joint::Break);
            w
        };
        // In the middle; the next line is pushed along.
        let w = vec![broken(&[20.0, 20.0], &[1]), words(&[10.0])];
        let moves = arrange(flow(&[0.0, -12.0], 60.0, false), &w);
        assert_eq!(moves, [vec![(0.0, 0.0), (-23.0, -12.0)], vec![(23.0, 0.0)]]);
        // An empty line in between, and one at the end.
        let w = [broken(&[20.0, 0.0, 20.0, 0.0], &[1, 2, 3])];
        let y = |moves: Vec<Vec<Shift>>| moves[0].iter().map(|m| m.1).collect::<Vec<_>>();
        assert_eq!(y(arrange(flow(&[0.0], 90.0, false), &w)), [0.0, -12.0, -24.0, -36.0]);
        // An empty line before everything.
        assert_eq!(y(arrange(flow(&[0.0], 90.0, false), &[broken(&[20.0, 20.0], &[0])])), [-12.0, -12.0]);
        // The line before a break is not stretched.
        let moves = arrange(flow(&[0.0], 46.0, true), &[broken(&[20.0, 20.0, 20.0], &[2])]);
        assert_eq!(moves[0], [(0.0, 0.0), (0.0, 0.0), (-46.0, -12.0)]);
    }

    #[test]
    fn columns_stay_where_they_are() {
        // The columns were at 40 and 80. What was typed has moved them by 10.
        let row = |first: f64| {
            let word = |x0, x1, joint| Word { x0, x1, joint };
            vec![word(0.0, first, Joint::Space), word(50.0, 60.0, Joint::Column(40.0)), word(90.0, 100.0, Joint::Column(80.0))]
        };
        let below = words(&[10.0]);
        let moves = |first| arrange(flow(&[0.0, -12.0], 95.0, false), &[row(first), below.clone()]);
        assert_eq!(moves(30.0), [vec![(0.0, 0.0), (-10.0, 0.0), (-10.0, 0.0)], vec![(0.0, 0.0)]]);
        // A long text pushes only the column that is in the way.
        assert_eq!(moves(45.0)[0], [(0.0, 0.0), (-2.0, 0.0), (-10.0, 0.0)]);
        // Nothing gets into the next row, even if the last column is too far right.
        assert_eq!(moves(75.0), [vec![(0.0, 0.0), (28.0, 0.0), (1.0, 0.0)], vec![(0.0, 0.0)]]);
        // Text that can be broken goes on below, and so does everything under the row.
        let word = |x0, x1, joint| Word { x0, x1, joint };
        let mut long = vec![word(0.0, 20.0, Joint::Space), word(20.0, 30.0, Joint::Glued), word(30.0, 40.0, Joint::Glued)];
        long.extend([word(60.0, 70.0, Joint::Column(40.0)), word(100.0, 110.0, Joint::Column(80.0))]);
        assert_eq!(
            arrange(flow(&[0.0, -12.0], 95.0, false), &[long, below.clone()]),
            [vec![(0.0, 0.0), (-20.0, -12.0), (-20.0, -12.0), (-20.0, 0.0), (-20.0, 0.0)], vec![(0.0, -12.0)]]
        );
        // The first cell is empty now.
        let rest = row(30.0).split_off(1);
        assert_eq!(arrange(flow(&[0.0], 95.0, false), &[rest])[0], [(-10.0, 0.0), (-10.0, 0.0)]);
    }

    #[test]
    fn hyphens_disappear_inside_a_line() {
        let whole = |limit| Flow { whole: true, ..flow(&[0.0, -12.0], limit, false) };
        let mut w = vec![words(&[20.0, 14.0]), words(&[20.0, 10.0])];
        w[1][0].joint = Joint::Hyphen(4.0);
        // 20 + 3 + 14 - 4 + 20 = 53
        let (moves, hidden) = whole(54.0).arrange(&w, &[true, false]);
        assert_eq!((&moves[1][..], &hidden[..]), (&[(33.0, 12.0), (-23.0, 0.0)][..], &[(0, 1)][..]));
        let (moves, hidden) = whole(50.0).arrange(&w, &[true, false]);
        assert_eq!((moves.concat(), hidden), (vec![(0.0, 0.0); 4], vec![]));
        // Without a hyphen the parts are one word and go down together.
        w[1][0].joint = Joint::Glued;
        let (moves, _) = whole(50.0).arrange(&w, &[true, false]);
        assert_eq!((moves[0][1], moves[1][0]), ((-23.0, -12.0), (14.0, 0.0)));
    }

    #[test]
    fn typing_changes_only_the_line_it_belongs_to() {
        let after = |new: &str| {
            let line = |text: &str, space| Segment { text: text.into(), space, breaks: 0, outer: false };
            let mut s = vec![line("one two", true), line("three di-", false), line("vided", false)];
            change(&mut s, new);
            assert_eq!(joined(&s), new);
            s.into_iter().map(|s| s.text + if s.space { "_" } else { "" }).collect::<Vec<_>>()
        };
        assert_eq!(after("one two three di-vided"), ["one two_", "three di-", "vided"]);
        assert_eq!(after("one two  three di-vided"), ["one two _", "three di-", "vided"]);
        assert_eq!(after("one two x three di-vided"), ["one two x_", "three di-", "vided"]);
        assert_eq!(after("one two xthree di-vided"), ["one two_", "xthree di-", "vided"]);
        assert_eq!(after("one twothree di-vided"), ["one two", "three di-", "vided"]);
        assert_eq!(after("one two three divided"), ["one two_", "three di", "vided"]);
        assert_eq!(after("one ed"), ["one ", "", "ed"]);
        assert_eq!(after("x"), ["x", "", ""]);
        assert_eq!(after(""), ["", "", ""]);
    }
}
