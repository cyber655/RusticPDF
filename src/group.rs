//! Several things on a page that are selected together: the text, pictures and
//! shapes in an area.

use crate::flow;
use crate::font::UNKNOWN;
use crate::geom::{Point, quad_of};
use crate::scene::{Bounds, Granularity, Scene, Selection, Unit};
use crate::shape::{self, order};
use std::collections::HashSet;
use std::ops::Range;

/// Lines reach into those above and below them. Between the baseline and this
/// height, in parts of the font size, there is only their own text.
const MIDDLE: f64 = 0.5;
/// In points. Also a perfectly straight drag touches something.
const TINY: f64 = 0.1;
/// Sides that are this close to each other (points) are in the same place.
const SAME: f64 = 1.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// Ranges of units in some lines. No line is in there twice.
    pub text: Vec<(usize, Range<usize>)>,
    pub pictures: Vec<usize>,
    /// Every piece of a shape on its own.
    pub drawings: Vec<usize>,
}

/// Everything that an area touches, given by two of its corners in page space. Of
/// text, it is as much as a click would select. If there is nothing, it is what the
/// area is on top of.
pub fn in_area(scene: &Scene, corners: [Point; 2], granularity: Granularity) -> Option<Selection> {
    let mut area = Bounds::EMPTY;
    area.add(&corners);
    let grown = Bounds { x0: area.x0 - TINY, y0: area.y0 - TINY, x1: area.x1 + TINY, y1: area.y1 + TINY };
    let area = grown.intersect(&page_of(scene));
    let (pictures, drawings) = others_in(scene, &area);
    let group = Group { text: text_in(scene, &area, granularity), pictures, drawings };
    let middle = ((area.x0 + area.x1) / 2.0, (area.y0 + area.y1) / 2.0);
    group.select(scene, granularity).or_else(|| shape::hit(scene, middle, 0.0))
}

impl Group {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.has_only_text()
    }

    pub fn has_only_text(&self) -> bool {
        self.pictures.is_empty() && self.drawings.is_empty()
    }

    /// What was put on top of a page, compared to how it was `before`.
    pub fn added(scene: &Scene, before: &Scene) -> Group {
        let is_new = |line: &usize| scene.lines[*line].runs.iter().all(|r| *r >= before.runs.len());
        let lines = (0..scene.lines.len()).filter(is_new);
        Group {
            text: lines.map(|l| (l, 0..scene.lines[l].units.len())).collect(),
            pictures: (before.pictures.len()..scene.pictures.len()).collect(),
            drawings: (before.drawings.len()..scene.drawings.len()).collect(),
        }
    }

    /// Select it. A single thing is selected the same way as with a click.
    pub fn select(self, scene: &Scene, granularity: Granularity) -> Option<Selection> {
        if self.is_empty() {
            return None;
        }
        let single = match (&self.text[..], &self.pictures[..], &self.drawings[..]) {
            ([], [i], []) => Some(Selection::Picture(*i)),
            ([], [], [first, ..]) => {
                let is_one = scene.drawings[*first].paint.is_some() && shape::whole(scene, *first) == self.drawings;
                is_one.then(|| Selection::Drawing(self.drawings.clone()))
            }
            ([(line, units)], [], []) if granularity != Granularity::Paragraph => {
                Some(Selection::Text { line: *line, units: units.clone() })
            }
            (text, [], []) => {
                let lines: Vec<usize> = text.iter().map(|(line, _)| *line).collect();
                let is_one = text.iter().all(|part| is_whole(scene, part)) && scene.paragraph(lines[0]) == lines;
                is_one.then_some(Selection::Paragraph(lines))
            }
            _ => None,
        };
        Some(single.unwrap_or(Selection::Group(self)))
    }

    /// Its text for the clipboard, without letters of which nobody knows what they are.
    pub fn text(&self, scene: &Scene) -> String {
        let is_known = |(line, _): &&(usize, Range<usize>)| {
            scene.lines[*line].units.iter().any(|u| !u.is_space() && u.text != UNKNOWN)
        };
        let known: Vec<(usize, Range<usize>)> = self.text.iter().filter(is_known).cloned().collect();
        let mut out: Vec<String> = vec![];
        for parts in known.chunk_by(|a, b| is_whole(scene, a) == is_whole(scene, b)) {
            if is_whole(scene, &parts[0]) {
                let lines: Vec<usize> = parts.iter().map(|(line, _)| *line).collect();
                out.push(flow::text_of(scene, &lines));
            } else {
                out.extend(parts.iter().map(|(line, units)| scene.text(*line, units.clone()).trim().to_string()));
            }
        }
        out.join("\n").replace(UNKNOWN, "").trim().into()
    }

    /// Of its thickest line. Half of that is outside of the path.
    pub fn thickness(&self, scene: &Scene) -> f64 {
        let paints = self.drawings.iter().filter_map(|i| scene.drawings[*i].paint.as_ref());
        paints.filter(|p| p.stroke.is_some()).map(|p| p.thickness).fold(0.0, f64::max)
    }
}

fn is_whole(scene: &Scene, (line, units): &(usize, Range<usize>)) -> bool {
    units.len() == scene.lines[*line].units.len()
}

fn page_of(scene: &Scene) -> Bounds {
    let b = &scene.page_box;
    Bounds { x0: b.x0, y0: b.y0, x1: b.x1, y1: b.y1 }
}

/// Where a picture is, as far as it is on the page.
pub fn picture_area(scene: &Scene, picture: usize) -> Bounds {
    let mut area = Bounds::EMPTY;
    area.add(&scene.quad(&Selection::Picture(picture)));
    area.intersect(&page_of(scene))
}

fn meet(a: &Bounds, b: &Bounds) -> bool {
    let both = a.intersect(b);
    both.x1 > both.x0 && both.y1 > both.y0
}

fn text_in(scene: &Scene, area: &Bounds, granularity: Granularity) -> Vec<(usize, Range<usize>)> {
    let mut out = vec![];
    let mut taken = HashSet::new();
    for (i, line) in scene.lines.iter().enumerate() {
        let is_touched = |x0: f64, x1: f64| {
            let mut letters = Bounds::EMPTY;
            letters.add(&quad_of(&line.frame, x0, 0.0, x1, MIDDLE * line.size));
            meet(area, &letters)
        };
        let (start, end) = line.extent(&(0..line.units.len()));
        if taken.contains(&i) || !is_touched(start, end) {
            continue;
        }
        let is_marked = |u: &Unit| !u.is_space() && is_touched(u.x0, u.x1);
        let Some(first) = line.units.iter().position(is_marked) else { continue };
        let last = line.units.iter().rposition(is_marked).unwrap_or(first);
        match granularity {
            Granularity::Paragraph => {
                let lines = scene.paragraph(i).into_iter().filter(|l| taken.insert(*l));
                out.extend(lines.map(|l| (l, 0..scene.lines[l].units.len())));
            }
            Granularity::Line => out.push((i, 0..line.units.len())),
            Granularity::Word => out.push((i, line.word_at(first).start..line.word_at(last).end)),
            Granularity::Letter => out.push((i, first..last + 1)),
        }
    }
    out
}

/// Pictures and shapes.
fn others_in(scene: &Scene, area: &Bounds) -> (Vec<usize>, Vec<usize>) {
    let size = |b: &Bounds| (b.x1 - b.x0) * (b.y1 - b.y0);
    let is_taken = |b: &Bounds| {
        // What goes on beyond all sides is the background of what was meant, unless
        // most of it is in the area.
        let is_around = b.x0 < area.x0 + SAME && b.y0 < area.y0 + SAME && b.x1 > area.x1 - SAME && b.y1 > area.y1 - SAME;
        meet(area, b) && (!is_around || size(area) > 0.5 * size(b))
    };
    let areas: Vec<Bounds> = (0..scene.pictures.len()).map(|i| picture_area(scene, i)).collect();
    let is_patch = |i: &usize| scene.pictures[*i].is_patch;
    let taken: Vec<usize> = (0..areas.len()).filter(|i| !is_patch(i) && is_taken(&areas[*i])).collect();
    // What hides letters of a scan belongs to it.
    let is_on_taken = |i: &usize| is_patch(i) && taken.iter().any(|k| meet(&areas[*k], &areas[*i]));
    let pictures: Vec<usize> = (0..areas.len()).filter(|i| taken.contains(i) || is_on_taken(i)).collect();

    let is_in = |i: &usize| scene.drawings[*i].is_visible() && is_taken(&scene.drawings[*i].area);
    let (white, mut drawings): (Vec<usize>, Vec<usize>) =
        (0..scene.drawings.len()).filter(is_in).partition(|i| scene.drawings[*i].is_white);
    // Something white can only be seen in front of something else. On another page it
    // would hide what is there.
    let place = |i: usize| order(scene, scene.drawings[i].stream, scene.drawings[i].ops.start);
    let behind = pictures.iter().map(|i| (order(scene, scene.pictures[*i].stream, scene.pictures[*i].op), areas[*i]));
    let behind: Vec<_> = behind.chain(drawings.iter().map(|i| (place(*i), scene.drawings[*i].area))).collect();
    drawings.extend(white.into_iter().filter(|i| {
        let own = place(*i);
        behind.iter().any(|(other, b)| *other < own && meet(b, &scene.drawings[*i].area))
    }));
    drawings.sort_unstable();
    (pictures, drawings)
}
