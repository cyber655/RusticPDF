//! Editing by surgery: replaces the operators that draw the selected element
//! and restores the graphics state behind them, leaving all other bytes alone.

use crate::document::{PageBox, Pdf, Resolve};
use crate::font::{Code, Font};
use crate::geom::Affine;
use crate::lexer::{Op, fmt_num, parse};
use crate::scene::{Item, Line, Place, Run, Scene, Selection, StreamCtx, Unit};
use anyhow::{Context, Result, bail};
use lopdf::{Dictionary, Object, ObjectId, Stream};
use std::collections::HashMap;
use std::ops::Range;

/// Side effects of a text edit that the user should know about.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Notes {
    /// Stand-in font used for letters missing from the original font.
    pub substitute: Option<String>,
    /// Characters that no available font can draw; they were left out.
    pub missing: Vec<char>,
}

/// Result of retyping text.
#[derive(Debug, Default, Clone)]
pub struct Retyped {
    pub notes: Notes,
    /// Where a text cursor goes: in front of every character of the new text
    /// and behind the last one, in points along the line's baseline.
    pub carets: Vec<f64>,
}

/// Move, rotate or scale the selection. `m` works in page space.
pub fn transform(pdf: &mut Pdf, scene: &Scene, sel: &Selection, m: &Affine) -> Result<()> {
    match sel {
        Selection::Picture(i) => {
            let pic = &scene.pictures[*i];
            let bytes = picture_op(scene, pic.stream, pic.op, Some(m))?;
            write_stream(pdf, scene, pic.stream, vec![(pic.op, bytes)], vec![])
        }
        Selection::Text { line, units } => {
            restyle(pdf, scene, *line, units, false, |p| p.transform = Some(*m))
        }
    }
}

pub fn set_color(pdf: &mut Pdf, scene: &Scene, line: usize, units: &Range<usize>, c: [f32; 3]) -> Result<()> {
    restyle(pdf, scene, line, units, true, |p| p.color = Some(c))
}

pub fn delete(pdf: &mut Pdf, scene: &Scene, sel: &Selection) -> Result<()> {
    match sel {
        Selection::Picture(i) => {
            let pic = &scene.pictures[*i];
            write_stream(pdf, scene, pic.stream, vec![(pic.op, vec![])], vec![])
        }
        Selection::Text { line, units } => {
            // Deleting a word also takes one of the two spaces around it.
            let all = &scene.lines[*line].units;
            let space = |i: Option<usize>| i.and_then(|i| all.get(i)).is_none_or(|u| u.is_space());
            let mut units = units.clone();
            if !all[units.clone()].iter().any(|u| u.is_space())
                && space(units.start.checked_sub(1))
                && space(Some(units.end))
            {
                if units.end < all.len() {
                    units.end += 1;
                } else {
                    units.start = units.start.saturating_sub(1);
                }
            }
            replace_text(pdf, scene, *line, &units, "").map(|_| ())
        }
    }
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
    struct Change {
        units: Range<usize>,
        host: usize,
        insert_at: usize,
        pieces: Vec<Piece>,
    }
    let line = &scene.lines[line_index];
    let scale = |ri: usize| {
        let m = scene.runs[line.runs[ri]].matrix_at(0.0);
        m.a.hypot(m.b)
    };
    let mut result = Retyped::default();
    let mut changes = vec![];
    let mut delta = 0.0;
    let mut at = range.start;
    for mut hunk in diff(line, range, new) {
        let (mut host, mut insert_at, mut start) = insertion_point(scene, line, &hunk.units);
        let run = &scene.runs[line.runs[host]];
        let font = &scene.fonts[run.font];
        if hunk.needs_stand_in(pdf, font) {
            // One word, one font: letters of two different fonts look broken.
            hunk.grow_to_word(line, range, |u| matches!(u, Place::InRun { run, .. }
                if scene.runs[line.runs[run]].font == scene.runs[line.runs[host]].font));
            (host, insert_at, start) = insertion_point(scene, line, &hunk.units);
        }
        let run = &scene.runs[line.runs[host]];
        let (pieces, advances) = shape(pdf, &scene.fonts[run.font], run, &hunk.text, &mut result.notes)?;

        for u in &line.units[at..hunk.units.start] {
            push_carets(&mut result.carets, u, delta);
        }
        at = hunk.units.end;
        let mut x = start + delta;
        for a in advances {
            result.carets.push(x);
            x += a * scale(host);
        }
        let mut removed = 0.0;
        for ri in 0..line.runs.len() {
            let run = &scene.runs[line.runs[ri]];
            if let Some(items) = items_in(line, ri, &hunk.units) {
                removed += run.items[items].iter().map(|i| run.advance(&scene.fonts, i)).sum::<f64>() * scale(ri);
            }
            removed += closed_gap(line, ri, &hunk.units);
        }
        delta = x - start - removed;
        changes.push(Change { units: hunk.units, host, insert_at, pieces });
    }
    for u in &line.units[at..range.end] {
        push_carets(&mut result.carets, u, delta);
    }
    let end = match changes.last() {
        // Behind freshly typed text at the end of the range.
        Some(c) if c.units.end == range.end => {
            let old_end = if range.end > 0 { line.units[range.end - 1].x1 } else { line.units[0].x0 };
            old_end + delta
        }
        _ => line.units[range.end.max(1) - 1].x1 + delta,
    };
    result.carets.push(end);
    if changes.is_empty() {
        return Ok(result);
    }

    let mut out = StreamEdit::default();
    // How far everything right of the changes so far moves, in points.
    let mut shift = 0.0;
    for (ri, &run_index) in line.runs.iter().enumerate() {
        let run = &scene.runs[run_index];
        let mut splices: Vec<(Range<usize>, &[Piece])> = vec![];
        for c in &changes {
            shift -= closed_gap(line, ri, &c.units);
            let removed = items_in(line, ri, &c.units);
            if ri == c.host {
                splices.push((removed.unwrap_or(c.insert_at..c.insert_at), &c.pieces));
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
        if touched || moved.abs() > 1e-6 {
            let dir = line.frame.apply_vec((moved, 0.0));
            out.runs.push((
                run_index,
                vec![Part {
                    items,
                    transform: (moved.abs() > 1e-6).then(|| Affine::translate(dir.0, dir.1)),
                    ..Part::default()
                }],
            ));
        }
    }
    out.write(pdf, scene)?;
    Ok(result)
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

// ---- text: comparing -----------------------------------------------------

/// Units that are replaced by new text.
#[derive(Debug, PartialEq)]
struct Hunk {
    units: Range<usize>,
    text: String,
}

impl Hunk {
    fn needs_stand_in(&self, pdf: &mut Pdf, font: &Font) -> bool {
        let missing: String =
            self.text.chars().filter(|c| !c.is_whitespace() && font.encode(*c).is_none()).collect();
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
/// disturb what is between them.
fn diff(line: &Line, range: &Range<usize>, new: &str) -> Vec<Hunk> {
    let (range, new) = narrow(line, range, new);
    if range.is_empty() && new.is_empty() {
        return vec![];
    }
    let old: Vec<(char, usize)> =
        range.clone().flat_map(|u| line.units[u].text.chars().map(move |c| (c, u))).collect();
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
                    for k in h.units.end..unit {
                        h.text.push_str(&line.units[k].text);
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

// ---- text: planning ------------------------------------------------------

#[derive(Clone)]
enum Piece {
    Original(Item),
    /// Glyph from an embedded system font.
    Foreign { font: ObjectId, gid: u16, width: f64 },
}

impl Piece {
    fn advance(&self, run: &Run, fonts: &[Font]) -> f64 {
        match self {
            Piece::Original(i) => run.advance(fonts, i),
            Piece::Foreign { width, .. } => (width / 1000.0 * run.size + run.char_space) * run.h_scale,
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
    color: Option<[f32; 3]>,
}

#[derive(Default)]
struct StreamEdit {
    /// No glyph moves, so existing clips can stay in force.
    stays_in_place: bool,
    runs: Vec<(usize, Vec<Part>)>,
}

/// Items of run `ri` covered by a range of units.
fn items_in(line: &Line, ri: usize, units: &Range<usize>) -> Option<Range<usize>> {
    let mut items = line.units[units.clone()].iter().filter_map(|u| match u.place {
        Place::InRun { run, item } if run == ri => Some(item),
        _ => None,
    });
    let first = items.next()?;
    Some(first..items.last().unwrap_or(first) + 1)
}

/// Shrink a replacement to the part that really differs.
fn narrow(line: &Line, range: &Range<usize>, mut new: &str) -> (Range<usize>, String) {
    let (mut a, mut b) = (range.start, range.end);
    while a < b && !line.units[a].text.is_empty() && new.starts_with(&line.units[a].text[..]) {
        new = &new[line.units[a].text.len()..];
        a += 1;
    }
    while b > a && !line.units[b - 1].text.is_empty() && new.ends_with(&line.units[b - 1].text[..]) {
        new = &new[..new.len() - line.units[b - 1].text.len()];
        b -= 1;
    }
    (a..b, new.to_string())
}

/// Which run takes new text, in front of which of its items, and where is
/// that along the baseline? New text looks like the text it replaces, or like
/// what precedes it.
fn insertion_point(scene: &Scene, line: &Line, range: &Range<usize>) -> (usize, usize, f64) {
    let glyph = |u: &Unit| match u.place {
        Place::InRun { run, item } => Some((run, item)),
        Place::Before { .. } => None,
    };
    let units = &line.units;
    let x = units.get(range.start).map_or(units[units.len() - 1].x1, |u| u.x0);
    if let Some((run, item)) = units[range.clone()].iter().find_map(glyph) {
        return (run, item, x);
    }
    // At the start of a word, stay with that word: in justified text the
    // space in front of it can be wider than its space character.
    let after_space = range.start.checked_sub(1).is_none_or(|i| units[i].is_space());
    if let Some(next) = units.get(range.end).filter(|u| after_space && !u.is_space())
        && let Some((run, item)) = glyph(next)
    {
        return (run, item, x);
    }
    if let Some(i) = units[..range.start].iter().rposition(|u| glyph(u).is_some()) {
        let (run, item) = glyph(&units[i]).unwrap();
        return (run, item + 1, units[range.start - 1].x1);
    }
    let (run, item) =
        units[range.end..].iter().find_map(glyph).unwrap_or((0, scene.runs[line.runs[0]].items.len()));
    (run, item, x)
}

/// Turn new text into glyphs of the run's font, or of a stand-in. Also returns
/// the width of every character in text space.
fn shape(
    pdf: &mut Pdf,
    font: &Font,
    run: &Run,
    text: &str,
    notes: &mut Notes,
) -> Result<(Vec<Piece>, Vec<f64>)> {
    /// Gap for a space in fonts that have none, in 1/1000 em.
    const GAP: f64 = -280.0;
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
            for _ in word.chars() {
                slots.push(Some(out.len()));
                out.push(Piece::Original(match font.encode(' ') {
                    Some(c) => Item::Glyph(c),
                    None => Item::Adjust(GAP / run.h_scale.max(0.1)),
                }));
            }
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
        out[slot] = Piece::Foreign { font, gid, width };
    }
    let em = run.size * run.h_scale / 1000.0;
    let advance = |p: &Piece| match p {
        Piece::Original(Item::Glyph(c)) => {
            let word = if c.len == 1 && c.code == 32 { run.word_space } else { 0.0 };
            font.width(*c) * em + (run.char_space + word) * run.h_scale
        }
        Piece::Original(Item::Adjust(a)) => -a * em,
        Piece::Foreign { width, .. } => width * em + run.char_space * run.h_scale,
    };
    let advances = slots.into_iter().map(|s| s.map_or(0.0, |s| advance(&out[s]))).collect();
    Ok((out, advances))
}

/// Apply a change of position or color to a range of units.
fn restyle(
    pdf: &mut Pdf,
    scene: &Scene,
    line_index: usize,
    units: &Range<usize>,
    stays_in_place: bool,
    style: impl Fn(&mut Part),
) -> Result<()> {
    let line = &scene.lines[line_index];
    let mut out = StreamEdit { stays_in_place, ..Default::default() };
    for (ri, &run_index) in line.runs.iter().enumerate() {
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
    out.write(pdf, scene)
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

/// Resources that edited content needs: category, name, object.
type NewResources = Vec<(&'static str, Vec<u8>, ObjectId)>;

fn put_pieces(out: &mut Vec<u8>, run: &Run, pieces: &[Piece], names: &HashMap<ObjectId, Vec<u8>>) {
    let font_of = |p: &Piece| if let Piece::Foreign { font, .. } = p { Some(*font) } else { None };
    let mut switched = false;
    for group in pieces.chunk_by(|a, b| font_of(a) == font_of(b)) {
        let font = font_of(&group[0]);
        if let Some(f) = font {
            put_name(out, &names[&f]);
            put(out, &[run.size], "Tf");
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
                Piece::Original(Item::Glyph(c)) => format!("{:0w$X}", c.code, w = c.len as usize * 2),
                Piece::Foreign { gid, .. } => format!("{gid:04X}"),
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

impl StreamEdit {
    fn write(self, pdf: &mut Pdf, scene: &Scene) -> Result<()> {
        let Some((first, _)) = self.runs.first() else { return Ok(()) };
        let stream = scene.runs[*first].stream;
        let ctx = &scene.streams[stream];

        let mut names: HashMap<ObjectId, Vec<u8>> = HashMap::new();
        let mut resources: NewResources = vec![];
        let pieces = self.runs.iter().flat_map(|(_, parts)| parts).flat_map(|p| &p.items);
        for p in pieces {
            if let Piece::Foreign { font, .. } = p
                && !names.contains_key(font)
            {
                let name = free_name(pdf, &ctx.resources, "Font", "EdF", *font, names.len());
                names.insert(*font, name.clone());
                resources.push(("Font", name, *font));
            }
        }

        let mut edits = vec![];
        for (run_index, parts) in &self.runs {
            let run = &scene.runs[*run_index];
            let op = &ctx.ops[run.op];
            let state = State::at(ctx, run.op, &scene.page_box);
            let mut out = vec![];
            if op.name == b"\"" {
                put(&mut out, &[run.word_space], "Tw");
                put(&mut out, &[run.char_space], "Tc");
            }
            // Text pushed out of a clip rectangle (say, a table cell) would
            // become invisible, so moved or changed text leaves the clip.
            let escape = if self.stays_in_place { None } else { state.outermost_clip() };
            if let Some(level) = escape {
                out.extend_from_slice(b"ET\n");
                state.leave(&mut out, level);
                out.extend_from_slice(b"q\n");
                state.replay(&mut out, ctx, level.., false);
                out.extend_from_slice(b"BT\n");
            }
            for part in parts {
                let start = Affine::translate(run.x_before + part.x, 0.0).then(&run.line_matrix);
                let tm = match &part.transform {
                    Some(m) => start.then(&m.in_space(&run.ctm).context("This text cannot be moved")?),
                    None => start,
                };
                put_matrix(&mut out, &tm, "Tm");
                if let Some(c) = part.color {
                    put(&mut out, &c.map(|v| v as f64), "rg");
                }
                put_pieces(&mut out, run, &part.items, &names);
                if part.color.is_some() {
                    state.restore_fill(&mut out, ctx);
                }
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
            edits.push((run.op, out));
        }
        write_stream(pdf, scene, stream, edits, resources)
    }
}

// ---- pictures ------------------------------------------------------------

fn picture_op(scene: &Scene, stream: usize, op: usize, m: Option<&Affine>) -> Result<Vec<u8>> {
    let ctx = &scene.streams[stream];
    let state = State::at(ctx, op, &scene.page_box);
    let m = m.copied().unwrap_or(Affine::IDENTITY);
    let draw = &ctx.data[ctx.ops[op].range.clone()];
    let mut out = vec![];
    let too_flat = "This picture cannot be transformed";
    if let Some(level) = state.outermost_clip() {
        // The clip (a rounded corner, a crop) has to turn with the picture:
        // go back to before it was set and draw everything transformed.
        let outside = state.levels[level].start.then(&ctx.base);
        state.leave(&mut out, level);
        out.extend_from_slice(b"q\n");
        put_matrix(&mut out, &m.in_space(&outside).context(too_flat)?, "cm");
        state.replay(&mut out, ctx, level.., true);
        out.extend_from_slice(draw);
        out.extend_from_slice(b"\nQ\n");
        state.reenter(&mut out, ctx, level);
    } else {
        let ctm = state.ctm.then(&ctx.base);
        out.extend_from_slice(b"q\n");
        put_matrix(&mut out, &m.in_space(&ctm).context(too_flat)?, "cm");
        out.extend_from_slice(draw);
        out.extend_from_slice(b"\nQ\n");
    }
    Ok(out)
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
    /// Operators that changed the state on this level.
    entries: Vec<(Range<usize>, Kind)>,
}

/// The open `q` levels at some operator and what was set on each. Replaying it
/// reproduces the state after leaving a level.
struct State {
    levels: Vec<Level>,
    ctm: Affine,
}

impl State {
    fn at(ctx: &StreamCtx, upto: usize, page: &PageBox) -> State {
        let mut levels = vec![Level { start: Affine::IDENTITY, entries: vec![] }];
        let mut ctm = Affine::IDENTITY;
        // Path being built: byte range, whether it is a single rectangle that
        // covers the page, and whether `W` was seen.
        let mut path: Option<(Range<usize>, bool)> = None;
        let mut clip: Option<(Range<usize>, bool)> = None;
        for op in &ctx.ops[..upto] {
            let top = levels.last_mut().unwrap();
            match &op.name[..] {
                b"q" => levels.push(Level { start: ctm, entries: vec![] }),
                b"Q" => {
                    if levels.len() > 1 {
                        ctm = levels.pop().unwrap().start;
                    }
                }
                b"cm" => {
                    if let Some([a, b, c, d, e, f]) = op.nums() {
                        ctm = Affine::new(a, b, c, d, e, f).then(&ctm);
                        top.entries.push((op.range.clone(), Kind::Other));
                    }
                }
                b"g" | b"rg" | b"k" | b"cs" | b"sc" | b"scn" => {
                    top.entries.push((op.range.clone(), Kind::Fill))
                }
                b"G" | b"RG" | b"K" | b"CS" | b"SC" | b"SCN" | b"gs" | b"w" | b"J" | b"j" | b"M" | b"d"
                | b"ri" | b"i" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Tf" | b"Tr" | b"Ts" => {
                    top.entries.push((op.range.clone(), Kind::Other))
                }
                b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" => {
                    let covers = path.is_none() && op.name == b"re" && covers_page(op, &ctm.then(&ctx.base), page);
                    match &mut path {
                        Some((r, c)) => {
                            r.end = op.range.end;
                            *c = false;
                        }
                        None => path = Some((op.range.clone(), covers)),
                    }
                }
                b"W" | b"W*" => {
                    if let Some((r, covers)) = &path {
                        clip = Some((r.start..op.range.end, *covers));
                    }
                }
                b"n" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                    path = None;
                    if let Some((r, covers)) = clip.take() {
                        top.entries.push((r, if covers { Kind::PageClip } else { Kind::Clip }));
                    }
                }
                _ => {}
            }
        }
        State { levels, ctm }
    }

    fn outermost_clip(&self) -> Option<usize> {
        self.levels.iter().position(|l| l.entries.iter().any(|(_, k)| *k == Kind::Clip))
    }

    /// Close all levels from `level` on. Level 0 is the wrapper `q` that
    /// `write_stream` puts around the content.
    fn leave(&self, out: &mut Vec<u8>, level: usize) {
        for _ in level..self.levels.len() {
            out.extend_from_slice(b"Q\n");
        }
    }

    fn replay(&self, out: &mut Vec<u8>, ctx: &StreamCtx, levels: std::ops::RangeFrom<usize>, clips: bool) {
        for l in &self.levels[levels] {
            self.replay_level(out, ctx, l, clips);
        }
    }

    fn replay_level(&self, out: &mut Vec<u8>, ctx: &StreamCtx, l: &Level, clips: bool) {
        for (range, kind) in &l.entries {
            let is_clip = matches!(kind, Kind::Clip | Kind::PageClip);
            if is_clip && !clips {
                continue;
            }
            out.extend_from_slice(&ctx.data[range.clone()]);
            out.extend_from_slice(if is_clip { b" n\n" } else { b"\n" });
        }
    }

    fn reenter(&self, out: &mut Vec<u8>, ctx: &StreamCtx, level: usize) {
        for l in &self.levels[level..] {
            out.extend_from_slice(b"q\n");
            self.replay_level(out, ctx, l, true);
        }
    }

    fn restore_fill(&self, out: &mut Vec<u8>, ctx: &StreamCtx) {
        let mut any = false;
        for (range, _) in self.levels.iter().flat_map(|l| &l.entries).filter(|(_, k)| *k == Kind::Fill) {
            out.extend_from_slice(&ctx.data[range.clone()]);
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
fn splice(ctx: &StreamCtx, mut edits: Vec<(usize, Vec<u8>)>) -> Vec<u8> {
    edits.sort_by_key(|(op, _)| *op);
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
        let replacement = match edits.next_if(|(e, _)| *e == i) {
            Some((_, bytes)) => bytes,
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
    category: &str,
    prefix: &str,
    target: ObjectId,
    skip: usize,
) -> Vec<u8> {
    let used = pdf.doc.look(resources, category.as_bytes()).and_then(|o| pdf.doc.dict(o));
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

fn with_resources(pdf: &Pdf, base: &Dictionary, added: &NewResources) -> Dictionary {
    let mut out = base.clone();
    for (category, name, id) in added {
        let mut sub = pdf
            .doc
            .look(&out, category.as_bytes())
            .and_then(|o| o.as_dict().ok())
            .cloned()
            .unwrap_or_default();
        sub.set(name.clone(), *id);
        out.set(*category, sub);
    }
    out
}

/// Store an edited stream. A form may be shown in several places, so it is
/// never changed in place: the edited copy is linked in by its parents, up to
/// the page.
fn write_stream(
    pdf: &mut Pdf,
    scene: &Scene,
    mut stream: usize,
    mut edits: Vec<(usize, Vec<u8>)>,
    mut added: NewResources,
) -> Result<()> {
    loop {
        let ctx = &scene.streams[stream];
        let data = splice(ctx, edits);
        debug_assert!(!parse(&data).is_empty());
        let resources = with_resources(pdf, &ctx.resources, &added);
        let Some((parent, op)) = ctx.parent else {
            let mut st = Stream::new(Dictionary::new(), data);
            let _ = st.compress();
            let content = pdf.add(st);
            let mut page = pdf.page_dict(scene.page).clone();
            page.set("Contents", content);
            page.set("Resources", resources);
            pdf.set(scene.page, page);
            pdf.touch(scene.page);
            return Ok(());
        };
        let Some(Object::Stream(form)) = ctx.form.and_then(|f| pdf.doc.objects.get(&f)) else {
            bail!("This element is stored in a way that cannot be edited");
        };
        let mut dict = form.dict.clone();
        for key in [&b"Filter"[..], b"DecodeParms", b"Length"] {
            dict.remove(key);
        }
        dict.set("Resources", resources);
        let mut st = Stream::new(dict, data);
        let _ = st.compress();
        let id = pdf.add(st);
        let name = free_name(pdf, &scene.streams[parent].resources, "XObject", "EdX", id, 0);
        let mut call = vec![];
        put_name(&mut call, &name);
        call.extend_from_slice(b"Do\n");
        edits = vec![(op, call)];
        added = vec![("XObject", name, id)];
        stream = parent;
    }
}
