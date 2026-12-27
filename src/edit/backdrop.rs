//! Takes the background of a scan away, so that the page is white paper with real text.
//!
//! Whatever is not recognized text stays: unclear lines, stamps, signatures, photos and
//! the lines of tables are cut out of the scan and put back in the same place.
//! If it is not certain what is paper, or something is hidden behind the scan, the
//! page keeps its background.

use super::scan::{Shown, TracedLine};
use super::{Category, NewResource, Replacement, State, StreamEdits, free_name, from_view, put_matrix, put_name};
use crate::document::{Pdf, Resolve, num_of};
use crate::geom::Affine;
use crate::picture::NewPicture;
use crate::scene::{OpRef, Picture, Scene};
use anyhow::{Context, Result};
use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, RgbImage};
use lopdf::Object;

/// The pictures of a scan cover at least this part of the page.
const LEAST_COVER: f64 = 0.5;
/// At least this part of the page has to be paper, and no darker than this, from 0 to 255.
const LEAST_PAPER: f64 = 0.4;
const DARKEST_PAPER: usize = 110;
/// Paper can be that much darker in some places, for example near the fold of a book.
const SHADOW: f32 = 0.7;
/// Such shadows are soft. With a larger step than this between two squares, it is a gray
/// box or a picture.
const STEP: f32 = 0.05;
/// Only what is lighter than this gets lighter still, so that paper is white without
/// changing the colors of pictures.
const LIGHT: f32 = 0.75;
/// The sides of the squares in which paper and ink are looked for, in points.
const PAPER_TILE: f64 = 24.0;
const INK_CELL: f64 = 3.0;
/// Ink that is not farther away than this many cells belongs together.
const REACH: usize = 2;
/// Less ink than this is dust, in square points. A full stop has about 1.
const DUST: f64 = 0.4;
/// Shadows of the scanner are that close to the edge, as a part of the page.
const MARGIN: f64 = 0.03;
/// More pieces than this become a single one.
const MANY: usize = 60;
/// The pieces do not need more pixels per inch than this.
const SHARPEST: f64 = 300.0;
const QUALITY: u8 = 80;

/// What has to be known about the scan before it is read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    /// It only has black and white pixels.
    pub is_bilevel: bool,
}

impl Backdrop {
    /// `None` if the page has no such background, or it cannot be taken away.
    pub fn of(pdf: &Pdf, scene: &Scene) -> Option<Backdrop> {
        let scans: Vec<&Picture> = scene.pictures.iter().filter(|p| !p.is_patch).collect();
        let (width, height) = scene.page_box.size();
        let cover = scans.iter().map(|p| p.matrix.det().abs()).sum::<f64>() / (width * height);
        if !scene.complete || scene.has_unknown || cover < LEAST_COVER {
            return None;
        }
        // What was behind the scan would suddenly be visible.
        let last = scans.iter().map(|p| order(scene, p.stream, p.op)).max()?;
        let is_behind = |stream: usize, op: usize| order(scene, stream, op) < last;
        let texts = scene.lines.iter().flat_map(|l| &l.runs).map(|r| &scene.runs[*r]);
        let drawings = scene.drawings.iter().filter(|d| d.is_visible() && !d.is_white);
        if texts.clone().any(|r| is_behind(r.stream, r.op))
            || drawings.clone().any(|d| is_behind(d.stream, d.ops.start))
        {
            return None;
        }
        // The pieces take the place of the first picture, and are cut off like it.
        let first = first_of(scene)?;
        let is_cut = State::at(&scene.streams[first.stream], first.op, &scene.page_box).outermost_clip().is_some();
        if scans.len() > 1 && (is_cut || scans.iter().any(|p| p.stream != first.stream)) {
            return None;
        }
        Some(Backdrop { is_bilevel: scans.iter().all(|p| is_bilevel(pdf, scene, p)) })
    }
}

/// The scan, or the first part of it.
fn first_of(scene: &Scene) -> Option<&Picture> {
    scene.pictures.iter().filter(|p| !p.is_patch).min_by_key(|p| order(scene, p.stream, p.op))
}

/// When something is drawn: the operator on the page, then the one in the form it calls, and so on.
fn order(scene: &Scene, mut stream: usize, op: usize) -> Vec<usize> {
    let mut out = vec![op];
    while let Some(OpRef { stream: parent, op }) = scene.streams[stream].parent {
        out.push(op);
        stream = parent;
    }
    out.reverse();
    out
}

fn is_bilevel(pdf: &Pdf, scene: &Scene, picture: &Picture) -> bool {
    let ctx = &scene.streams[picture.stream];
    let all = pdf.doc.look(&ctx.resources, b"XObject").and_then(|o| pdf.doc.dict(o));
    let dict = ctx.ops[picture.op].name_arg().and_then(|n| pdf.doc.look(all?, n)).and_then(|o| pdf.doc.dict(o));
    dict.is_some_and(|d| {
        let is_stencil = matches!(pdf.doc.look(d, b"ImageMask"), Some(Object::Boolean(true)));
        is_stencil || num_of(pdf.doc.look(d, b"BitsPerComponent")) == Some(1.0)
    })
}

/// A part of a scan that stays, and where: the unit square → points of the page as displayed.
pub struct Piece {
    picture: NewPicture,
    place: Affine,
}

/// Everything on a page but its paper and the text that was recognized. `None` if it
/// is not clear what is paper, such as on a photo.
pub fn pieces(shown: &Shown, lines: &[TracedLine], backdrop: Backdrop) -> Option<Vec<Piece>> {
    let [width, height] = shown.image.size.map(|v| v as usize);
    let mut pixels: Vec<[u8; 3]> = shown.image.rgba.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]).collect();
    for line in lines {
        line.hide(&mut pixels, width, height, shown.scale);
    }
    let paper = Paper::of(&pixels, width, height, shown.scale)?;
    let ink = Ink::find(&pixels, width, height, shown.scale, &paper);
    let cut = |area: &Area| {
        let part = |y: usize| (area.x0..area.x1).map(move |x| (x, y));
        let color = |(x, y): (usize, usize)| {
            let i = y * width + x;
            // White paper around it is packed best.
            if ink.is_kept(x, y) { paper.whitened(pixels[i], x, y, ink.threshold) } else { [255; 3] }
        };
        let data: Vec<[u8; 3]> = (area.y0..area.y1).flat_map(part).map(color).collect();
        let (w, h) = ((area.x1 - area.x0) as u32, (area.y1 - area.y0) as u32);
        // Scanners often add a slight cast to gray pages.
        let colored =
            data.iter().filter(|[r, g, b]| r.abs_diff(*g).max(g.abs_diff(*b)).max(r.abs_diff(*b)) > 24).count();
        let image: Option<DynamicImage> = if colored * 500 < data.len() {
            let gray =
                data.iter().map(|[r, g, b]| ((3 * u32::from(*r) + 6 * u32::from(*g) + u32::from(*b)) / 10) as u8);
            GrayImage::from_raw(w, h, gray.collect()).map(Into::into)
        } else {
            RgbImage::from_raw(w, h, data.concat()).map(Into::into)
        };
        let mut image = image?;
        let k = SHARPEST / (72.0 * shown.scale);
        if !backdrop.is_bilevel && k < 0.9 {
            let side = |length: u32| ((f64::from(length) * k).round() as u32).max(1);
            image = image.resize_exact(side(w), side(h), FilterType::CatmullRom);
        }
        let picture = NewPicture::from_pixels(&image, None);
        let picture = if backdrop.is_bilevel { picture.in_black_and_white() } else { picture.packed(QUALITY) };
        let place = Affine::new(f64::from(w), 0.0, 0.0, -f64::from(h), area.x0 as f64, area.y1 as f64);
        Some(Piece { picture, place: place.then(&Affine::scale(1.0 / shown.scale, 1.0 / shown.scale)) })
    };
    ink.areas.iter().map(cut).collect()
}

/// Put the pieces in the place of the scan. Everything else is still in front of them.
pub(super) fn replace(pdf: &mut Pdf, scene: &Scene, pieces: &[Piece], edits: &mut StreamEdits) -> Result<()> {
    let first = first_of(scene).context("There is no scan on this page")?;
    let to_page = from_view(scene)?;
    // The operator already draws in the place of the scan.
    let from_page = first.matrix.invert().context("This picture is too flat")?;
    let mut bytes = vec![];
    for (i, piece) in pieces.iter().enumerate() {
        let object = piece.picture.clone().store(pdf);
        let name = free_name(pdf, &scene.streams[first.stream].resources, Category::XObject, "EdS", object, i);
        bytes.extend_from_slice(b"q\n");
        put_matrix(&mut bytes, &piece.place.then(&to_page).then(&from_page), "cm");
        put_name(&mut bytes, &name);
        bytes.extend_from_slice(b"Do\nQ\n");
        edits.entry(first.stream).or_default().added.push(NewResource { category: Category::XObject, name, object });
    }
    for picture in &scene.pictures {
        // The patches of an earlier recognition have nothing to hide any more.
        let is_first = (picture.stream, picture.op) == (first.stream, first.op);
        let bytes = if is_first { std::mem::take(&mut bytes) } else { vec![] };
        edits.entry(picture.stream).or_default().ops.push(Replacement { op: picture.op, bytes });
    }
    Ok(())
}

fn light(p: [u8; 3]) -> f32 {
    0.3 * f32::from(p[0]) + 0.59 * f32::from(p[1]) + 0.11 * f32::from(p[2])
}

/// The color of the paper, which can have shadows.
struct Paper {
    tile: usize,
    columns: usize,
    rows: usize,
    colors: Vec<[f32; 3]>,
}

impl Paper {
    fn of(pixels: &[[u8; 3]], width: usize, height: usize, scale: f64) -> Option<Paper> {
        // Most pixels of a page have about the brightness of its paper.
        let mut counts = [0usize; 256];
        pixels.iter().for_each(|p| counts[light(*p) as usize] += 1);
        let around = |i: usize| counts[i.saturating_sub(4)..(i + 5).min(256)].iter().sum::<usize>();
        let usual = (DARKEST_PAPER..256).max_by_key(|i| around(*i))?;
        let is_paper = |l: f32| l > SHADOW * usual as f32;
        let bright: usize = counts[(SHADOW * usual as f32) as usize..].iter().sum();
        if (bright as f64) < LEAST_PAPER * pixels.len() as f64 || usual <= DARKEST_PAPER {
            return None;
        }
        let tile = ((PAPER_TILE * scale) as usize).max(8);
        let (columns, rows) = (width.div_ceil(tile), height.div_ceil(tile));
        let color = |i: usize| {
            let (left, top) = (i % columns * tile, i / columns * tile);
            let row = |y: usize| &pixels[y * width + left..y * width + (left + tile).min(width)];
            let mut all: Vec<[u8; 3]> =
                (top..(top + tile).min(height)).flat_map(row).copied().filter(|p| is_paper(light(*p))).collect();
            // Without enough of it, the tile is in a photo or a dark box.
            if 4 * all.len() < tile * tile {
                return None;
            }
            // Rather a bright one, because soft shadows of pictures are no paper.
            let bright = all.len() * 3 / 4;
            all.select_nth_unstable_by(bright, |a, b| light(*a).total_cmp(&light(*b)));
            Some(all[bright].map(f32::from))
        };
        let known: Vec<Option<[f32; 3]>> = (0..columns * rows).map(color).collect();
        let (mut sum, mut count) = ([0.0f64; 3], 0.0);
        for p in pixels.iter().filter(|p| (light(**p) as usize).abs_diff(usual) <= 4) {
            (0..3).for_each(|c| sum[c] += f64::from(p[c]));
            count += 1.0;
        }
        let usual = sum.map(|v| (v / count) as f32);
        Some(Paper { tile, columns, rows, colors: filled(without_boxes(known, columns, usual), columns)? })
    }

    /// Between the middles of the tiles around it.
    fn at(&self, x: usize, y: usize) -> [f32; 3] {
        let between = |at: usize, count: usize| {
            let at = ((at as f32 + 0.5) / self.tile as f32 - 0.5).clamp(0.0, (count - 1) as f32);
            (at as usize, (at as usize + 1).min(count - 1), at.fract())
        };
        let ((c0, c1, right), (r0, r1, down)) = (between(x, self.columns), between(y, self.rows));
        let mix = |a: f32, b: f32, k: f32| a + (b - a) * k;
        std::array::from_fn(|c| {
            let row =
                |r: usize| mix(self.colors[r * self.columns + c0][c], self.colors[r * self.columns + c1][c], right);
            mix(row(r0), row(r1), down).max(1.0)
        })
    }

    /// How much darker than the paper a pixel is, or how different its color. From 0 to 1.
    fn difference(&self, pixel: [u8; 3], x: usize, y: usize) -> f32 {
        let paper = self.at(x, y);
        let part: [f32; 3] = std::array::from_fn(|c| f32::from(pixel[c]) / paper[c]);
        1.0 - part.into_iter().fold(f32::MAX, f32::min).min(1.0)
    }

    /// The color as it would be on white paper.
    fn whitened(&self, pixel: [u8; 3], x: usize, y: usize, threshold: f32) -> [u8; 3] {
        let paper = self.at(x, y);
        // Also without the grain.
        let white = 1.0 - threshold / 2.0;
        let part = |c: usize| f32::from(pixel[c]) / paper[c];
        let lighter = |v: f32| if v < LIGHT { v } else { LIGHT + (v - LIGHT) * (1.0 - LIGHT) / (white - LIGHT) };
        std::array::from_fn(|c| (255.0 * lighter(part(c))).round().min(255.0) as u8)
    }
}

/// Only the tiles with about the `usual` color, and those that get darker little by
/// little from there.
fn without_boxes(known: Vec<Option<[f32; 3]>>, columns: usize, usual: [f32; 3]) -> Vec<Option<[f32; 3]>> {
    let is_near = |a: [f32; 3], b: [f32; 3]| (0..3).all(|c| (a[c] - b[c]).abs() <= STEP * usual[c].max(1.0));
    let mut is_paper: Vec<bool> = known.iter().map(|color| color.is_some_and(|c| is_near(c, usual))).collect();
    let mut next: Vec<usize> = (0..known.len()).filter(|i| is_paper[*i]).collect();
    while let Some(i) = next.pop() {
        let beside = [
            (i % columns > 0).then(|| i - 1),
            (i % columns + 1 < columns).then_some(i + 1),
            i.checked_sub(columns),
            Some(i + columns),
        ];
        for n in beside.into_iter().flatten().filter(|n| *n < known.len()) {
            if !is_paper[n] && known[i].zip(known[n]).is_some_and(|(a, b)| is_near(a, b)) {
                is_paper[n] = true;
                next.push(n);
            }
        }
    }
    known.into_iter().zip(is_paper).map(|(color, is_paper)| color.filter(|_| is_paper)).collect()
}

/// Gaps get the mean of what is around them. `None` if there is nothing but gaps.
fn filled(mut known: Vec<Option<[f32; 3]>>, columns: usize) -> Option<Vec<[f32; 3]>> {
    let rows = known.len() / columns;
    while known.iter().any(Option::is_none) {
        let near = |i: usize| {
            let (x, y) = (i % columns, i / columns);
            let all = (y.saturating_sub(1)..(y + 2).min(rows))
                .flat_map(move |r| (x.saturating_sub(1)..(x + 2).min(columns)).map(move |c| r * columns + c));
            let colors: Vec<[f32; 3]> = all.filter_map(|n| known[n]).collect();
            (!colors.is_empty())
                .then(|| std::array::from_fn(|c| colors.iter().map(|v| v[c]).sum::<f32>() / colors.len() as f32))
        };
        let new: Vec<(usize, [f32; 3])> =
            (0..known.len()).filter(|i| known[*i].is_none()).filter_map(|i| Some((i, near(i)?))).collect();
        if new.is_empty() {
            return None;
        }
        new.into_iter().for_each(|(i, color)| known[i] = Some(color));
    }
    known.into_iter().collect()
}

/// In pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Area {
    fn size(&self) -> usize {
        (self.x1 - self.x0) * (self.y1 - self.y0)
    }

    fn with(&self, o: &Area) -> Area {
        Area { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    fn meets(&self, o: &Area) -> bool {
        self.x0.max(o.x0) < self.x1.min(o.x1) && self.y0.max(o.y0) < self.y1.min(o.y1)
    }
}

/// What stays of the scan.
struct Ink {
    cell: usize,
    columns: usize,
    /// The cells with ink, and those around them.
    kept: Vec<bool>,
    areas: Vec<Area>,
    /// What differs more than that from the paper is ink.
    threshold: f32,
}

impl Ink {
    fn find(pixels: &[[u8; 3]], width: usize, height: usize, scale: f64, paper: &Paper) -> Ink {
        let differences: Vec<f32> =
            pixels.iter().enumerate().map(|(i, p)| paper.difference(*p, i % width, i / width)).collect();
        // Most of the page is paper, so this is its grain.
        let mut sample: Vec<f32> = differences.iter().step_by(7).copied().filter(|d| *d < 0.25).collect();
        let at = sample.len() * 3 / 4;
        let noise = if sample.is_empty() { 0.0 } else { *sample.select_nth_unstable_by(at, f32::total_cmp).1 };
        let threshold = (4.0 * noise).clamp(0.09, 0.35);

        let cell = ((INK_CELL * scale) as usize).max(3);
        let (columns, rows) = (width.div_ceil(cell), height.div_ceil(cell));
        let mut counts = vec![0usize; columns * rows];
        for (i, _) in differences.iter().enumerate().filter(|(_, d)| **d > threshold) {
            counts[i / width / cell * columns + i % width / cell] += 1;
        }
        // A single pixel is only grain.
        let has_ink: Vec<bool> = counts.iter().map(|n| *n >= 2.max(cell * cell / 50)).collect();
        let near = |i: usize, reach: usize| {
            let (x, y) = (i % columns, i / columns);
            let rows = y.saturating_sub(reach)..(y + reach + 1).min(rows);
            rows.flat_map(move |r| {
                (x.saturating_sub(reach)..(x + reach + 1).min(columns)).map(move |c| r * columns + c)
            })
        };
        let (mut kept, mut seen, mut areas) = (vec![false; columns * rows], vec![false; columns * rows], vec![]);
        let (side, below) = ((MARGIN * columns as f64).ceil() as usize, (MARGIN * rows as f64).ceil() as usize);
        for first in 0..has_ink.len() {
            if seen[first] || !has_ink[first] {
                continue;
            }
            seen[first] = true;
            let mut group = vec![first];
            let mut next = 0;
            while let Some(i) = group.get(next).copied() {
                next += 1;
                for n in near(i, REACH).filter(|n| has_ink[*n]) {
                    if !std::mem::replace(&mut seen[n], true) {
                        group.push(n);
                    }
                }
            }
            let amount = group.iter().map(|i| counts[*i]).sum::<usize>() as f64 / (scale * scale);
            let is_all =
                |in_place: &dyn Fn(usize, usize) -> bool| group.iter().all(|i| in_place(i % columns, i / columns));
            let is_shadow = is_all(&|x, _| x < side) && group.iter().any(|i| i % columns == 0)
                || is_all(&|x, _| x + side >= columns) && group.iter().any(|i| i % columns + 1 == columns)
                || is_all(&|_, y| y < below) && group.iter().any(|i| i / columns == 0)
                || is_all(&|_, y| y + below >= rows) && group.iter().any(|i| i / columns + 1 == rows);
            if amount < DUST || is_shadow {
                continue;
            }
            let mut area: Option<Area> = None;
            // With one more cell around it, for the soft edges of letters.
            for i in group.into_iter().flat_map(|i| near(i, 1)) {
                kept[i] = true;
                let (x, y) = (i % columns * cell, i / columns * cell);
                let own = Area { x0: x, y0: y, x1: (x + cell).min(width), y1: (y + cell).min(height) };
                area = Some(area.map_or(own, |a| a.with(&own)));
            }
            areas.extend(area);
        }
        Ink { cell, columns, kept, areas: joined(areas), threshold }
    }

    fn is_kept(&self, x: usize, y: usize) -> bool {
        self.kept[y / self.cell * self.columns + x / self.cell]
    }
}

/// Join areas that overlap, or that hardly get larger that way.
fn joined(mut areas: Vec<Area>) -> Vec<Area> {
    let mut i = 0;
    while i < areas.len() {
        let is_near = |a: &Area, b: &Area| a.meets(b) || 10 * a.with(b).size() < 12 * (a.size() + b.size());
        if let Some(other) = (i + 1..areas.len()).find(|k| is_near(&areas[i], &areas[*k])) {
            let other = areas.swap_remove(other);
            areas[i] = areas[i].with(&other);
            // It may meet others now.
            i = 0;
        } else {
            i += 1;
        }
    }
    if areas.len() > MANY {
        areas = areas.into_iter().reduce(|a, b| a.with(&b)).into_iter().collect();
    }
    areas
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (usize, usize) = (400, 600);

    /// A page with some shadow and grain, and what is drawn on it.
    fn page(ink: impl Fn(usize, usize) -> Option<[u8; 3]>) -> Vec<[u8; 3]> {
        let paper = |x: usize, y: usize| {
            let v = 235 - (x / 20) as u8 - ((x * 31 + y * 17 + x * y) % 7) as u8;
            [v, v, v - 12]
        };
        (0..SIZE.0 * SIZE.1)
            .map(|i| (i % SIZE.0, i / SIZE.0))
            .map(|(x, y)| ink(x, y).unwrap_or_else(|| paper(x, y)))
            .collect()
    }

    fn found(pixels: &[[u8; 3]]) -> Option<Vec<Area>> {
        let paper = Paper::of(pixels, SIZE.0, SIZE.1, 1.0)?;
        Some(Ink::find(pixels, SIZE.0, SIZE.1, 1.0, &paper).areas)
    }

    #[test]
    fn only_ink_stays() {
        assert_eq!(found(&page(|_, _| None)), Some(vec![]));
        let stamp = |x: usize, y: usize| ((100..160).contains(&x) && (200..230).contains(&y)).then_some([180, 40, 40]);
        let areas = found(&page(stamp)).unwrap();
        assert_eq!(areas.len(), 1);
        let Area { x0, y0, x1, y1 } = areas[0];
        assert!(
            (90..=100).contains(&x0)
                && (190..=200).contains(&y0)
                && (160..=170).contains(&x1)
                && (230..=240).contains(&y1),
            "{areas:?}"
        );
    }

    #[test]
    fn shadows_at_the_edge_go_and_lines_near_it_stay() {
        assert_eq!(found(&page(|x, _| (x < 6).then_some([30; 3]))), Some(vec![]));
        assert_eq!(found(&page(|_, y| (y == 40 || y == 41).then_some([30; 3]))).unwrap().len(), 1);
    }

    #[test]
    fn light_gray_boxes_stay_and_soft_shadows_go() {
        let is_box = |x: usize, y: usize| (100..300).contains(&x) && (200..400).contains(&y);
        let areas = found(&page(|x, y| is_box(x, y).then_some([190; 3]))).unwrap();
        assert!(areas.len() == 1 && areas[0].size() >= 200 * 200, "{areas:?}");
        let shadow = |x: usize, y: usize| {
            let v = 225 - (x.max(200) - 200) as u8 / 4 - ((x * 31 + y * 17) % 7) as u8;
            (x > 200).then_some([v, v, v - 12])
        };
        assert_eq!(found(&page(shadow)), Some(vec![]));
    }

    #[test]
    fn photos_and_dark_pages_have_no_paper() {
        assert_eq!(found(&page(|_, _| Some([20, 30, 60]))), None);
        assert_eq!(found(&page(|x, y| Some([(x % 200) as u8, (y % 180) as u8, 40]))), None);
    }

    #[test]
    fn areas_are_joined_until_none_overlap() {
        let area = |x0, y0, x1, y1| Area { x0, y0, x1, y1 };
        let all = joined(vec![area(0, 0, 10, 10), area(50, 50, 60, 60), area(8, 8, 55, 55), area(200, 0, 210, 10)]);
        assert_eq!(all, [area(0, 0, 60, 60), area(200, 0, 210, 10)]);
    }
}
