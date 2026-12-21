//! Stand-ins from the operating system for letters a PDF font cannot draw.

use crate::font::Style;
use fontdb::{Database, ID};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

pub struct Face {
    pub name: String,
    data: Arc<Vec<u8>>,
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
}

const SANS: &[&str] = &["Arial", "Liberation Sans", "DejaVu Sans"];
const SERIF: &[&str] = &["Times New Roman", "Liberation Serif", "DejaVu Serif"];
const MONO: &[&str] = &["Courier New", "Liberation Mono", "DejaVu Sans Mono"];
const LAST_RESORT: &[&str] = &["Arial Unicode MS", "Segoe UI", "Noto Sans"];

impl SystemFonts {
    fn load_face(db: &Database, id: ID) -> Option<Face> {
        let info = db.face(id)?;
        let (data, index) = db.with_face_data(id, |d, i| (Arc::new(d.to_vec()), i))?;
        let face = ttf_parser::Face::parse(&data, index).ok()?;
        use ttf_parser::Permissions::*;
        let embeddable = matches!(face.permissions(), Some(Installable | Editable)) && face.is_subsetting_allowed();
        if face.tables().glyf.is_none() || !embeddable {
            return None;
        }
        Some(Face { name: info.post_script_name.clone(), data, index, used: BTreeMap::new() })
    }

    /// Best installed face that can draw all of `text`: the same font if it is
    /// installed, else one with a similar look.
    pub fn find(&mut self, ps_name: &str, style: Style, text: &str) -> Option<ID> {
        let db = self.db.get_or_insert_with(|| {
            let mut db = Database::new();
            db.load_system_fonts();
            db
        });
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
            face.as_ref().is_some_and(|f| {
                let parsed = f.parsed();
                text.chars().all(|c| parsed.glyph_index(c).is_some_and(|g| g.0 != 0))
            })
        })
    }

    pub fn face(&self, id: ID) -> Option<&Face> {
        self.faces.get(&id)?.as_ref()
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

fn face_width(face: &ttf_parser::Face, gid: u16) -> f64 {
    let units = face.units_per_em() as f64;
    face.glyph_hor_advance(ttf_parser::GlyphId(gid)).unwrap_or(0) as f64 * 1000.0 / units
}

impl Face {
    fn parsed(&self) -> ttf_parser::Face<'_> {
        ttf_parser::Face::parse(&self.data, self.index).expect("face was parsed before")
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
        let file = subsetter::subset(&self.data, self.index, &remap).ok()?;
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
