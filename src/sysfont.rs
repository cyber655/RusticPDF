//! Fonts of the operating system and those of the app: to choose from, and as stand-ins for letters
//! a PDF font cannot draw.

use crate::font::Style;
use crate::freefonts;
use crate::geom::Point;
use fontdb::{Database, ID};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

pub struct Face {
    pub name: String,
    data: Arc<dyn AsRef<[u8]> + Send + Sync>,
    index: u32,
    /// Glyphs used so far; only these end up in the saved file.
    used: BTreeMap<u16, char>,
}

/// Everything the document needs to embed a subset of a face.
pub struct Subset {
    pub base_font: String,
    pub file: Vec<u8>,
    pub cid_to_gid: Vec<u8>,
    pub to_unicode: Vec<u8>,
    /// (cid, width in 1/1000 em)
    pub widths: Vec<(u16, f64)>,
    pub ascent: f64,
    pub descent: f64,
    pub italic_angle: f64,
    pub bbox: [f64; 4],
    pub flags: i64,
}

#[derive(Default)]
pub struct SystemFonts {
    db: Option<Database>,
    faces: HashMap<ID, Option<Face>>,
    families: Option<BTreeMap<String, Vec<ID>>>,
}

const SANS: &[&str] = &["Arial", "Liberation Sans", "Arimo", "DejaVu Sans"];
const SERIF: &[&str] = &["Times New Roman", "Liberation Serif", "Tinos", "DejaVu Serif"];
const MONO: &[&str] = &["Courier New", "Liberation Mono", "Cousine", "DejaVu Sans Mono"];
const LAST_RESORT: &[&str] = &["Arial Unicode MS", "Segoe UI", "Noto Sans"];

/// Whether a face can be put into a PDF.
fn is_usable(face: &ttf_parser::Face) -> bool {
    use ttf_parser::Permissions::*;
    let is_allowed = matches!(face.permissions(), Some(Installable | Editable)) && face.is_subsetting_allowed();
    face.tables().glyf.is_some() && is_allowed
}

fn can_draw(face: &ttf_parser::Face, text: &str) -> bool {
    text.chars().all(|c| face.glyph_index(c).is_some_and(|g| g.0 != 0))
}

fn load_database() -> Database {
    let mut db = Database::new();
    db.load_system_fonts();
    for font in freefonts::all() {
        db.load_font_source(fontdb::Source::Binary(Arc::new(font)));
    }
    db
}

impl SystemFonts {
    fn load_face(db: &Database, id: ID) -> Option<Face> {
        let info = db.face(id)?;
        let (data, index): (Arc<dyn AsRef<[u8]> + Send + Sync>, u32) = match db.face_source(id)? {
            // Those of the app are in memory already.
            (fontdb::Source::Binary(data), index) => (data, index),
            _ => db.with_face_data(id, |d, i| (Arc::new(d.to_vec()) as _, i))?,
        };
        let face = ttf_parser::Face::parse((*data).as_ref(), index).ok()?;
        if !is_usable(&face) {
            return None;
        }
        Some(Face { name: info.post_script_name.clone(), data, index, used: BTreeMap::new() })
    }

    /// The installed families to choose from: those that can be put into a PDF
    /// and have normal letters.
    fn usable_families(&mut self) -> &BTreeMap<String, Vec<ID>> {
        let db = self.db.get_or_insert_with(load_database);
        self.families.get_or_insert_with(|| {
            let mut out: BTreeMap<String, Vec<ID>> = BTreeMap::new();
            for info in db.faces() {
                // A dot marks fonts that only the system itself is meant to use.
                let Some((family, _)) = info.families.first().filter(|(name, _)| !name.starts_with('.')) else { continue };
                let is_choice = |data: &[u8], index| {
                    ttf_parser::Face::parse(data, index).is_ok_and(|f| is_usable(&f) && can_draw(&f, "AZaz09"))
                };
                if db.with_face_data(info.id, is_choice) == Some(true) {
                    out.entry(family.clone()).or_default().push(info.id);
                }
            }
            out
        })
    }

    pub fn families(&mut self) -> impl Iterator<Item = &str> {
        self.usable_families().keys().map(String::as_str)
    }

    /// The face of a family that is closest to a style, if it can draw all of `text`.
    pub fn find_in(&mut self, family: &str, style: Style, text: &str) -> Option<ID> {
        let ids = self.usable_families().get(family)?.clone();
        let db = self.db.as_ref()?;
        let weight = if style.bold { fontdb::Weight::BOLD } else { fontdb::Weight::NORMAL };
        let distance = |id: &ID| {
            let info = db.face(*id)?;
            let is_italic = info.style != fontdb::Style::Normal;
            let is_other_width = info.stretch != fontdb::Stretch::Normal;
            Some((is_other_width, is_italic != style.italic, info.weight.0.abs_diff(weight.0)))
        };
        let id = ids.into_iter().min_by_key(distance)?;
        let face = self.faces.entry(id).or_insert_with(|| Self::load_face(db, id)).as_ref()?;
        can_draw(&face.parsed(), text).then_some(id)
    }

    /// Whether there is a font of exactly this name.
    pub fn has(&mut self, ps_name: &str) -> bool {
        self.db.get_or_insert_with(load_database).faces().any(|f| f.post_script_name == ps_name)
    }

    /// Best installed face that can draw all of `text`: the same font if it is
    /// installed, else one with a similar look.
    pub fn find(&mut self, ps_name: &str, style: Style, text: &str) -> Option<ID> {
        let db = self.db.get_or_insert_with(load_database);
        let mut candidates: Vec<ID> =
            db.faces().filter(|f| f.post_script_name == ps_name).map(|f| f.id).collect();
        let families = if style.mono { MONO } else if style.serif { SERIF } else { SANS };
        for family in families.iter().chain(LAST_RESORT) {
            candidates.extend(db.query(&fontdb::Query {
                families: &[fontdb::Family::Name(family)],
                weight: if style.bold { fontdb::Weight::BOLD } else { fontdb::Weight::NORMAL },
                stretch: fontdb::Stretch::Normal,
                style: if style.italic { fontdb::Style::Italic } else { fontdb::Style::Normal },
            }));
        }
        candidates.into_iter().find(|id| {
            let face = self.faces.entry(*id).or_insert_with(|| Self::load_face(db, *id));
            face.as_ref().is_some_and(|f| can_draw(&f.parsed(), text))
        })
    }

    pub fn face(&self, id: ID) -> Option<&Face> {
        self.faces.get(&id)?.as_ref()
    }

    /// The outlines of some text.
    pub fn outline(&self, id: ID, text: &str) -> Option<Outlined> {
        let face = self.face(id)?.parsed();
        let k = 1.0 / f64::from(face.units_per_em());
        let mut pen = Outline { edges: vec![], start: (0.0, 0.0), last: (0.0, 0.0), x: 0.0, k };
        let mut letters = vec![];
        for c in text.chars() {
            let glyph = face.glyph_index(c)?;
            face.outline_glyph(glyph, &mut pen);
            letters.push(std::mem::take(&mut pen.edges));
            pen.x += f64::from(face.glyph_hor_advance(glyph)?) * k;
        }
        Some(Outlined { letters, width: pen.x })
    }

    /// Glyph id and width (1/1000 em); remembers the glyph for embedding.
    pub fn use_char(&mut self, id: ID, c: char) -> Option<(u16, f64)> {
        let face = self.faces.get_mut(&id)?.as_mut()?;
        let (gid, width) = {
            let parsed = face.parsed();
            let gid = parsed.glyph_index(c)?;
            (gid.0, face_width(&parsed, gid.0))
        };
        face.used.insert(gid, c);
        Some((gid, width))
    }
}

/// The shapes of some letters, in parts of the font size.
pub struct Outlined {
    /// Straight edges of each letter, where it is in the text.
    pub letters: Vec<Vec<[Point; 2]>>,
    pub width: f64,
}

impl Outlined {
    pub fn edges(&self) -> Vec<[Point; 2]> {
        self.letters.concat()
    }
}

/// Draws these shapes.
struct Outline {
    edges: Vec<[Point; 2]>,
    start: Point,
    last: Point,
    /// Where the letter starts.
    x: f64,
    /// Size of a unit of the font.
    k: f64,
}

impl Outline {
    fn place(&self, x: f32, y: f32) -> Point {
        (self.x + f64::from(x) * self.k, f64::from(y) * self.k)
    }

    fn edge_to(&mut self, p: Point) {
        self.edges.push([self.last, p]);
        self.last = p;
    }

    /// A curve in a few straight pieces.
    fn curve(&mut self, at: impl Fn(f64) -> Point) {
        const PIECES: i32 = 5;
        for i in 1..=PIECES {
            self.edge_to(at(f64::from(i) / f64::from(PIECES)));
        }
    }
}

impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.last = self.place(x, y);
        self.start = self.last;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.edge_to(self.place(x, y));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, b, c) = (self.last, self.place(x1, y1), self.place(x, y));
        let at = |t: f64, side: fn(&Point) -> f64| {
            (1.0 - t).powi(2) * side(&a) + 2.0 * t * (1.0 - t) * side(&b) + t * t * side(&c)
        };
        self.curve(|t| (at(t, |p| p.0), at(t, |p| p.1)));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, b, c, d) = (self.last, self.place(x1, y1), self.place(x2, y2), self.place(x, y));
        let at = |t: f64, side: fn(&Point) -> f64| {
            let r = 1.0 - t;
            r * r * r * side(&a) + 3.0 * r * r * t * side(&b) + 3.0 * r * t * t * side(&c) + t * t * t * side(&d)
        };
        self.curve(|t| (at(t, |p| p.0), at(t, |p| p.1)));
    }

    fn close(&mut self) {
        self.edge_to(self.start);
    }
}

fn face_width(face: &ttf_parser::Face, gid: u16) -> f64 {
    let units = face.units_per_em() as f64;
    face.glyph_hor_advance(ttf_parser::GlyphId(gid)).unwrap_or(0) as f64 * 1000.0 / units
}

impl Face {
    fn parsed(&self) -> ttf_parser::Face<'_> {
        ttf_parser::Face::parse((*self.data).as_ref(), self.index).expect("face was parsed before")
    }

    /// The page content uses original glyph ids as CIDs. The subset renumbers
    /// glyphs, and the CIDToGIDMap translates, so content written earlier stays
    /// valid when more letters are added later.
    pub fn subset(&self) -> Option<Subset> {
        let face = self.parsed();
        let mut remap = subsetter::GlyphRemapper::new();
        let mut cid_to_gid = vec![0u8; (*self.used.keys().last()? as usize + 1) * 2];
        let mut chars = String::new();
        for (gid, ch) in &self.used {
            let new = remap.remap(*gid).to_be_bytes();
            cid_to_gid[*gid as usize * 2..][..2].copy_from_slice(&new);
            let mut buf = [0u16; 2];
            let hex: String = ch.encode_utf16(&mut buf).iter().map(|u| format!("{u:04X}")).collect();
            let _ = writeln!(chars, "1 beginbfchar <{gid:04X}> <{hex}> endbfchar");
        }
        let file = subsetter::subset((*self.data).as_ref(), self.index, &remap).ok()?;
        // Six letters derived from the content, as the PDF spec asks for.
        let mut hash = self.used.keys().fold(5381u64, |h, g| h.wrapping_mul(33) ^ *g as u64);
        let tag: String = (0..6)
            .map(|_| {
                let c = (b'A' + (hash % 26) as u8) as char;
                hash /= 26;
                c
            })
            .collect();
        let k = 1000.0 / face.units_per_em() as f64;
        let b = face.global_bounding_box();
        Some(Subset {
            base_font: format!("{tag}+{}", self.name),
            file,
            cid_to_gid,
            to_unicode: format!(
                "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
                 /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
                 /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
                 1 begincodespacerange <0000> <FFFF> endcodespacerange\n{chars}\
                 endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n"
            )
            .into_bytes(),
            widths: self.used.keys().map(|g| (*g, face_width(&face, *g))).collect(),
            ascent: face.ascender() as f64 * k,
            descent: face.descender() as f64 * k,
            italic_angle: face.italic_angle() as f64,
            bbox: [b.x_min, b.y_min, b.x_max, b.y_max].map(|v| v as f64 * k),
            flags: 4 | face.is_monospaced() as i64 | (face.is_italic() as i64) << 6,
        })
    }
}
