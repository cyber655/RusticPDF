//! Makes a file smaller when it is saved: its pictures get fewer pixels and are packed
//! as photos of a lower quality.
//!
//! The open document keeps the original pictures. Only the saved file has the smaller
//! ones, so saving again never makes them worse than once.

use crate::document::{Pdf, Resolve, name_of, num_of, unpacked};
use crate::pdfium::StdWidths;
use crate::scene::{PATCH, Scene};
use image::codecs::jpeg::{JpegDecoder, JpegEncoder};
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, GrayImage, ImageDecoder, RgbImage};
use lopdf::{Dictionary, Object, ObjectId, Stream};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// How much smaller the pictures of a saved file are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    /// Every picture stays exactly as it is.
    #[default]
    Original,
    /// In steps from `HIGHEST` to `SMALL`.
    Smaller(u8),
}

impl Quality {
    /// From one with a name to the next.
    pub const STEPS: u8 = 20;

    pub const HIGHEST: Quality = Quality::Smaller(0);
    pub const MEDIUM: Quality = Quality::Smaller(Self::STEPS);
    pub const SMALL: Quality = Quality::Smaller(2 * Self::STEPS);

    pub const NAMED: [(Quality, &'static str); 3] =
        [(Quality::HIGHEST, "Highest"), (Quality::MEDIUM, "Medium"), (Quality::SMALL, "Small")];

    /// The most pixels per inch, and the highest quality of photos in percent.
    pub fn limits(self) -> Option<(f64, u8)> {
        /// Of those with a name.
        const LIMITS: [(f64, f64); 3] = [(220.0, 85.0), (150.0, 70.0), (100.0, 50.0)];
        let Quality::Smaller(step) = self else { return None };
        let step = step.min(2 * Self::STEPS);
        let before = usize::from(step / Self::STEPS).min(1);
        let part = f64::from(step) / f64::from(Self::STEPS) - before as f64;
        let between = |from: f64, to: f64| (from + part * (to - from)).round();
        let (from, to) = (LIMITS[before], LIMITS[before + 1]);
        Some((between(from.0, to.0), between(from.1, to.1) as u8))
    }
}

/// A smaller picture has to save at least this part, or it is not worth it.
const WORTH_IT: f64 = 0.1;
/// Fewer pixels only make sense if there are that many times more than needed.
const TOO_MANY: f64 = 1.15;
/// Smaller ones are not worth looking at, in bytes.
const LEAST: usize = 2000;

/// What the numbers of a pixel mean.
enum Colors {
    Gray,
    Rgb,
    /// Each pixel is the number of a color.
    List {
        colors: Vec<u8>,
        base: Object,
        is_gray: bool,
    },
}

/// A picture that can be made smaller. It has everything that is needed for that, so
/// that this can be done on another thread.
pub struct Candidate {
    pub id: ObjectId,
    picture: Stream,
    /// How the pixels are packed, unless it is a JPEG file. They are only unpacked when it is
    /// the turn of this picture: those of a whole file may need several gigabytes.
    filters: Option<Dictionary>,
    colors: Colors,
    size: (u32, u32),
    /// The largest size it has on a page, in points.
    shown: (f64, f64),
    /// It says how transparent another picture is. That has to stay exact.
    is_mask: bool,
}

/// The pictures of a saved file, by the one they replace. `None` if there is nothing
/// to gain. The number is the length of the original, to notice when it has changed.
pub type Smaller = HashMap<ObjectId, (usize, Option<Stream>)>;

/// How the pictures of a file are stored at the moment. Most bytes are in pictures like this.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Packing {
    /// Pixels per inch.
    pub sharpness: f64,
    /// Of photos, in percent. `None` if most are stored without any loss.
    pub quality: Option<u8>,
}

impl Packing {
    /// `None` if there are no pictures that could be made smaller.
    pub fn of(candidates: &[Candidate]) -> Option<Packing> {
        let pictures = || candidates.iter().filter(|c| !c.is_mask);
        let weight = |c: &Candidate| c.picture.content.len() as f64;
        let sharpness = middle_of(pictures().map(|c| (c.sharpness(), weight(c))).collect())?;
        let all: f64 = pictures().map(weight).sum();
        let photos: Vec<(f64, f64)> =
            pictures().filter_map(|c| Some((f64::from(jpeg_quality(&c.picture.content)?), weight(c)))).collect();
        let is_mostly_photos = 2.0 * photos.iter().map(|p| p.1).sum::<f64>() >= all;
        let quality = middle_of(photos).filter(|_| is_mostly_photos).map(|q| q as u8);
        Some(Packing { sharpness, quality })
    }

    /// Whether pictures like these hardly get any smaller.
    pub fn is_within(&self, quality: Quality) -> bool {
        quality.limits().is_none_or(|(sharpness, percent)| {
            self.sharpness <= TOO_MANY * sharpness && self.quality.is_some_and(|q| q <= percent)
        })
    }
}

/// The middle one of some values with weights.
fn middle_of(mut values: Vec<(f64, f64)>) -> Option<f64> {
    values.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = values.iter().map(|v| v.1).sum::<f64>() / 2.0;
    let mut sum = 0.0;
    let middle = values.iter().find(|v| {
        sum += v.1;
        sum >= half
    });
    middle.map(|v| v.0)
}

/// All pictures of a file that can be made smaller. Black and white scans, print colors
/// and rare formats stay as they are, and so does what no page shows directly.
pub fn candidates(pdf: &Pdf, std: &StdWidths) -> Vec<Candidate> {
    let mask_of = |picture: &Stream| picture.dict.get(b"SMask").and_then(Object::as_reference).ok();
    let sizes = shown_sizes(pdf, std);
    // Several pictures can have the same mask, and it has to be good enough for the largest one.
    let mut masks: HashMap<ObjectId, (f64, f64)> = HashMap::new();
    for (id, shown) in &sizes {
        if let Some(Object::Stream(picture)) = pdf.doc.objects.get(id)
            && let Some(mask) = mask_of(picture)
        {
            enlarge(masks.entry(mask).or_default(), *shown);
        }
    }
    let mut out = vec![];
    for (id, shown) in sizes {
        let Some(Object::Stream(picture)) = pdf.doc.objects.get(&id) else { continue };
        if picture.dict.has(PATCH) {
            continue;
        }
        let mask = mask_of(picture);
        let candidate = Candidate::new(pdf, id, picture, shown, false);
        if candidate.is_some()
            && let Some(mask) = mask
            && let Some(Object::Stream(picture)) = pdf.doc.objects.get(&mask)
        {
            out.extend(Candidate::new(pdf, mask, picture, masks[&mask], true));
        }
        out.extend(candidate);
    }
    let mut seen = HashSet::new();
    out.retain(|c| seen.insert(c.id));
    out
}

/// Make a size as large as another one, in both directions.
fn enlarge(size: &mut (f64, f64), other: (f64, f64)) {
    *size = (size.0.max(other.0), size.1.max(other.1));
}

/// Where pictures are on the pages, and how large at most, in points.
fn shown_sizes(pdf: &Pdf, std: &StdWidths) -> HashMap<ObjectId, (f64, f64)> {
    let of_page = |page: ObjectId| {
        let scene = Scene::build(pdf, page, std);
        let size = |p: &crate::scene::Picture| {
            let ctx = &scene.streams[p.stream];
            let all = pdf.doc.look(&ctx.resources, b"XObject").and_then(|o| pdf.doc.dict(o))?;
            let id = all.get(ctx.ops[p.op].name_arg()?).and_then(Object::as_reference).ok()?;
            let m = &p.matrix;
            Some((id, (m.a.hypot(m.b), m.c.hypot(m.d))))
        };
        scene.pictures.iter().chain(&scene.hidden_pictures).filter_map(size).collect::<Vec<_>>()
    };
    let mut out: HashMap<ObjectId, (f64, f64)> = HashMap::new();
    for (id, (width, height)) in on_all_cores(pdf.pages(), |page| of_page(*page), || {}).into_iter().flatten() {
        enlarge(out.entry(id).or_default(), (width, height));
    }
    out
}

/// Do something with each item, several at the same time. The results have the same order.
pub fn on_all_cores<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync, done: impl Fn() + Sync) -> Vec<R> {
    // One core is left for the window.
    let count =
        std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1)).clamp(1, 8).min(items.len());
    let (next, results) = (AtomicUsize::new(0), Mutex::new(vec![]));
    std::thread::scope(|scope| {
        for _ in 0..count {
            scope.spawn(|| {
                while let Some((i, item)) =
                    Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|i| Some((i, items.get(i)?)))
                {
                    let result = work(item);
                    results.lock().unwrap_or_else(|e| e.into_inner()).push((i, result));
                    done();
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap_or_else(|e| e.into_inner());
    results.sort_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, r)| r).collect()
}

impl Candidate {
    fn new(pdf: &Pdf, id: ObjectId, picture: &Stream, shown: (f64, f64), is_mask: bool) -> Option<Candidate> {
        let dict = &picture.dict;
        let number = |key: &[u8]| num_of(pdf.doc.look(dict, key));
        let has = |key: &[u8]| pdf.doc.look(dict, key).is_some();
        // Something else depends on the exact pixels, or the numbers do not mean what they usually do.
        let is_special = [&b"ImageMask"[..], b"SMaskInData"].iter().any(|k| {
            matches!(pdf.doc.look(dict, k), Some(Object::Boolean(true))) || number(k).is_some_and(|n| n != 0.0)
        });
        let has_edge_color =
            pdf.doc.look(dict, b"SMask").and_then(|m| pdf.doc.dict(m)).is_some_and(|m| m.has(b"Matte"));
        if picture.content.len() < LEAST
            || is_special
            || has_edge_color
            || has(b"Mask")
            || has(b"Decode")
            || has(b"Matte")
        {
            return None;
        }
        let size = (number(b"Width")? as u32, number(b"Height")? as u32);
        if size.0 < 8 || size.1 < 8 || !(shown.0 > 0.0 && shown.1 > 0.0) {
            return None;
        }
        let filters = pdf.doc.filters(dict);
        let names: Vec<String> = match filters.get(b"Filter").ok() {
            Some(Object::Array(all)) => all.iter().filter_map(|f| name_of(Some(f))).collect(),
            one => name_of(one).into_iter().collect(),
        };
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let colors = colors_of(pdf, pdf.doc.look(dict, b"ColorSpace")?)?;
        let filters = match names[..] {
            ["DCTDecode"] if !has(b"DecodeParms") && !is_mask && !matches!(colors, Colors::List { .. }) => None,
            _ if number(b"BitsPerComponent") != Some(8.0) => return None,
            _ if names.iter().all(|f| {
                matches!(*f, "FlateDecode" | "LZWDecode" | "ASCII85Decode" | "ASCIIHexDecode" | "RunLengthDecode")
            }) =>
            {
                Some(filters)
            }
            _ => return None,
        };
        let picture = Stream { start_position: None, ..picture.clone() };
        Some(Candidate { id, picture, filters, colors, size, shown, is_mask })
    }

    /// In pixels per inch, in the direction in which that is less.
    fn sharpness(&self) -> f64 {
        72.0 * (f64::from(self.size.0) / self.shown.0).min(f64::from(self.size.1) / self.shown.1)
    }

    pub fn length(&self) -> usize {
        self.picture.content.len()
    }

    /// The picture for the saved file, if it is worth it.
    pub fn smaller(&self, quality: Quality) -> Option<Stream> {
        let (sharpness, percent) = quality.limits()?;
        let has_too_many = self.sharpness() > TOO_MANY * sharpness;
        let own = jpeg_quality(&self.picture.content).filter(|_| self.filters.is_none());
        // Packing the same pixels again would only add noise.
        if !has_too_many && own.is_some_and(|q| q <= percent) {
            return None;
        }
        // A higher quality than before does not bring anything back.
        let percent = own.map_or(percent, |q| percent.min(q));
        let mut image = self.pixels()?;
        if has_too_many {
            let k = sharpness / self.sharpness();
            let side = |length: u32| ((f64::from(length) * k).round() as u32).max(1);
            image = image.resize_exact(side(self.size.0), side(self.size.1), FilterType::CatmullRom);
        }
        let mut dict = self.picture.dict.clone();
        for key in [&b"Filter"[..], b"DecodeParms", b"Length"] {
            dict.remove(key);
        }
        dict.set("Width", i64::from(image.width()));
        dict.set("Height", i64::from(image.height()));
        dict.set("BitsPerComponent", 8);
        if let Colors::List { base, .. } = &self.colors {
            dict.set("ColorSpace", base.clone());
        }
        let is_gray = !image.color().has_color();
        let mut photo = vec![];
        // `encode_image` would make a file with colors of a gray picture.
        let encoder = &mut JpegEncoder::new_with_quality(&mut photo, percent);
        let packed = encoder.encode(image.as_bytes(), image.width(), image.height(), image.color().into()).is_ok()
            && !self.is_mask;
        let new = if packed && self.filters.is_none() {
            as_photo(dict, photo)
        } else {
            let pixels = if is_gray { image.into_luma8().into_raw() } else { image.into_rgb8().into_raw() };
            let mut exact = Stream::new(dict.clone(), pixels);
            let _ = exact.compress();
            // Drawings and screenshots are not much smaller as photos, but look worse.
            if packed && 2 * photo.len() < exact.content.len() { as_photo(dict, photo) } else { exact }
        };
        let is_worth_it = (new.content.len() as f64) < (1.0 - WORTH_IT) * self.length() as f64;
        is_worth_it.then_some(new)
    }

    fn pixels(&self) -> Option<DynamicImage> {
        let (width, height) = self.size;
        let gray = |data| Some(GrayImage::from_raw(width, height, data)?.into());
        let rgb = |data| Some(RgbImage::from_raw(width, height, data)?.into());
        let Some(filters) = &self.filters else {
            let decoder = JpegDecoder::new(Cursor::new(&self.picture.content)).ok()?;
            let wanted =
                if matches!(self.colors, Colors::Gray) { ExtendedColorType::L8 } else { ExtendedColorType::Rgb8 };
            // Print colors, for example, come out as something else.
            if decoder.original_color_type() != wanted || decoder.dimensions() != self.size {
                return None;
            }
            return DynamicImage::from_decoder(decoder).ok();
        };
        let mut data = unpacked(filters.clone(), &self.picture.content)?;
        let channels = if matches!(self.colors, Colors::Rgb) { 3 } else { 1 };
        let length = width as usize * height as usize * channels;
        // Some files have a line break behind the pixels.
        if data.len() < length || data.len() > length + 2 {
            return None;
        }
        data.truncate(length);
        match &self.colors {
            Colors::Gray => gray(data),
            Colors::Rgb => rgb(data),
            Colors::List { colors, is_gray, .. } => {
                let channels = if *is_gray { 1 } else { 3 };
                let color = |i: &u8| {
                    let from = usize::from(*i) * channels;
                    (from..from + channels).map(|c| colors.get(c).copied().unwrap_or(0))
                };
                let data = data.iter().flat_map(color).collect();
                if *is_gray { gray(data) } else { rgb(data) }
            }
        }
    }
}

fn as_photo(mut dict: Dictionary, data: Vec<u8>) -> Stream {
    dict.set("Filter", "DCTDecode");
    Stream::new(dict, data).with_compression(false)
}

/// `None` for print colors and other rare ones.
fn colors_of(pdf: &Pdf, space: &Object) -> Option<Colors> {
    let kind = |name: &str| match name {
        "DeviceGray" | "CalGray" | "G" => Some(Colors::Gray),
        "DeviceRGB" | "CalRGB" | "RGB" => Some(Colors::Rgb),
        _ => None,
    };
    let Object::Array(parts) = space else { return kind(&name_of(Some(space))?) };
    let part = |i: usize| parts.get(i).map(|o| pdf.doc.deref(o));
    match name_of(part(0)).as_deref()? {
        "ICCBased" => match num_of(pdf.doc.look(pdf.doc.dict(part(1)?)?, b"N"))? as i64 {
            1 => Some(Colors::Gray),
            3 => Some(Colors::Rgb),
            _ => None,
        },
        "Indexed" | "I" => {
            let is_gray = match colors_of(pdf, part(1)?)? {
                Colors::Gray => true,
                Colors::Rgb => false,
                Colors::List { .. } => return None,
            };
            let colors = match part(3)? {
                Object::String(bytes, _) => bytes.clone(),
                list => pdf.doc.stream_data(list)?,
            };
            Some(Colors::List { colors, base: parts[1].clone(), is_gray })
        }
        name => kind(name),
    }
}

/// The quality with which a JPEG file was packed, in percent, as most programs count it.
/// It is not in the file, but follows from how roughly the brightness is stored.
fn jpeg_quality(file: &[u8]) -> Option<u8> {
    /// The sum of the usual table for 50 %.
    const USUAL: f64 = 3688.0;
    let mut at = 2;
    if file.get(..2) != Some(&[0xFF, 0xD8]) {
        return None;
    }
    while let Some(&[0xFF, kind, high, low]) = file.get(at..at + 4) {
        let length = usize::from(u16::from_be_bytes([high, low]));
        let mut tables = file.get(at + 4..at + 2 + length)?;
        while kind == 0xDB && !tables.is_empty() {
            let (is_wide, number) = (tables[0] >> 4 != 0, tables[0] & 15);
            let bytes = if is_wide { 128 } else { 64 };
            let table = tables.get(1..1 + bytes)?;
            if number == 0 {
                let sum: f64 = if is_wide {
                    table.as_chunks::<2>().0.iter().map(|v| f64::from(u16::from_be_bytes(*v))).sum()
                } else {
                    table.iter().map(|v| f64::from(*v)).sum()
                };
                let scale = 100.0 * sum / USUAL;
                let quality = if scale <= 100.0 { (200.0 - scale) / 2.0 } else { 5000.0 / scale };
                return Some(quality.round().clamp(1.0, 100.0) as u8);
            }
            tables = &tables[1 + bytes..];
        }
        // The picture itself starts.
        if kind == 0xDA {
            return None;
        }
        at += 2 + length;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quality_of_a_photo_is_known() {
        let image = RgbImage::from_fn(64, 64, |x, y| image::Rgb([(x * 4) as u8, (y * 4) as u8, 128]));
        for quality in [20, 50, 75, 90] {
            let mut file = vec![];
            JpegEncoder::new_with_quality(&mut file, quality).encode_image(&image).unwrap();
            let found = jpeg_quality(&file).unwrap();
            assert!(found.abs_diff(quality) <= 1, "{found} instead of {quality}");
        }
        assert_eq!(jpeg_quality(b"no picture"), None);
        assert_eq!(jpeg_quality(&[0xFF, 0xD8, 0xFF, 0xDB, 0, 80, 0]), None, "the file ends too early");
    }

    #[test]
    fn every_step_makes_pictures_smaller() {
        assert_eq!(Quality::Original.limits(), None);
        assert_eq!(Quality::HIGHEST.limits(), Some((220.0, 85)));
        assert_eq!(Quality::Smaller(10).limits(), Some((185.0, 78)));
        assert_eq!(Quality::MEDIUM.limits(), Some((150.0, 70)));
        assert_eq!(Quality::SMALL.limits(), Some((100.0, 50)));
        assert_eq!(Quality::Smaller(255).limits(), Quality::SMALL.limits());
        let all: Vec<(f64, u8)> = (0..=2 * Quality::STEPS).filter_map(|s| Quality::Smaller(s).limits()).collect();
        assert!(all.windows(2).all(|w| w[1].0 < w[0].0 && w[1].1 <= w[0].1), "{all:?}");
    }

    #[test]
    fn a_photo_never_gets_a_higher_quality() {
        let image = RgbImage::from_fn(600, 600, |x, y| image::Rgb([(x / 3) as u8, (y / 3) as u8, (x * 7 + y * 13) as u8]));
        let mut file = vec![];
        JpegEncoder::new_with_quality(&mut file, 60).encode_image(&image).unwrap();
        // Two inches wide, so 300 dpi.
        let photo = Candidate {
            id: (1, 0),
            picture: as_photo(Dictionary::new(), file),
            filters: None,
            colors: Colors::Rgb,
            size: (600, 600),
            shown: (144.0, 144.0),
            is_mask: false,
        };
        let smaller = photo.smaller(Quality::HIGHEST).unwrap();
        assert_eq!(smaller.dict.get(b"Width").unwrap().as_i64().unwrap(), 440);
        let quality = jpeg_quality(&smaller.content).unwrap();
        assert!(quality.abs_diff(60) <= 2, "{quality}");
    }

    #[test]
    fn a_picture_without_all_of_its_pixels_stays_as_it_is() {
        let pixels: Vec<u8> = (0..600 * 600).map(|i| (i % 600 / 3) as u8).collect();
        let width = |pixels: Vec<u8>| {
            let picture = Candidate {
                id: (1, 0),
                picture: Stream::new(Dictionary::new(), pixels),
                filters: Some(Dictionary::new()),
                colors: Colors::Gray,
                size: (600, 600),
                shown: (144.0, 144.0),
                is_mask: false,
            };
            picture.smaller(Quality::HIGHEST).map(|s| s.dict.get(b"Width").unwrap().as_i64().unwrap())
        };
        assert_eq!(width(pixels.clone()), Some(440));
        assert_eq!(width([&pixels[..], b"\n"].concat()), Some(440), "a line break belongs to no pixel");
        assert_eq!(width(pixels[1..].to_vec()), None);
    }

    #[test]
    fn work_is_done_once_and_keeps_its_order() {
        let items: Vec<usize> = (0..100).collect();
        assert_eq!(on_all_cores(&items, |i| i * 2, || {}), (0..200).step_by(2).collect::<Vec<_>>());
        assert!(on_all_cores(&[], |i: &usize| *i, || {}).is_empty());
    }
}
