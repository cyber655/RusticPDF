//! Reading PDF fonts: character codes ↔ Unicode, widths, and – crucial for
//! editing – which letters an embedded font is really able to draw.

use crate::document::{Resolve, name_of, num_of};
use crate::lexer::{Lexeme, Lexer, Token};
use crate::pdfium::StdWidths;
use lopdf::{Dictionary, Document, Object};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, OnceLock};

const WIN_80_9F: &str = "€\u{0}‚ƒ„…†‡ˆ‰Š‹Œ\u{0}Ž\u{0}\u{0}‘’“”•–—˜™š›œ\u{0}žŸ";
const MAC_80_FF: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»…\u{a0}ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{0}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
const STD_A0_FF: &str = "\u{0}¡¢£⁄¥ƒ§¤'“«‹›ﬁﬂ\u{0}–†‡·\u{0}¶•‚„”»…‰\u{0}¿\u{0}`´ˆ˜¯˘˙¨\u{0}˚¸\u{0}˝˛ˇ—\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}Æ\u{0}ª\u{0}\u{0}\u{0}\u{0}ŁØŒº\u{0}\u{0}\u{0}\u{0}\u{0}æ\u{0}\u{0}\u{0}ı\u{0}\u{0}łøœß\u{0}\u{0}\u{0}\u{0}";

type Table = [Option<char>; 256];

fn table(first: usize, upper: &str) -> Table {
    let mut t = [None; 256];
    for (c, slot) in t.iter_mut().enumerate().take(127).skip(32) {
        *slot = char::from_u32(c as u32);
    }
    for (i, ch) in upper.chars().enumerate() {
        t[first + i] = (ch != '\0').then_some(ch);
    }
    t
}

static WIN: LazyLock<Table> = LazyLock::new(|| {
    let mut t = table(0x80, WIN_80_9F);
    for (c, slot) in t.iter_mut().enumerate().skip(0xA0) {
        *slot = char::from_u32(c as u32);
    }
    t
});
static MAC: LazyLock<Table> = LazyLock::new(|| table(0x80, MAC_80_FF));
static STD: LazyLock<Table> = LazyLock::new(|| {
    let mut t = table(0xA0, STD_A0_FF);
    t[0x27] = Some('’');
    t[0x60] = Some('‘');
    t
});

/// Every character that one of the classic single-byte encodings can express.
pub fn common_chars() -> HashSet<char> {
    WIN.iter().chain(MAC.iter()).chain(STD.iter()).flatten().copied().collect()
}

static GLYPH_NAMES: LazyLock<HashMap<&'static str, String>> = LazyLock::new(|| {
    include_str!("../assets/glyphlist.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(';'))
        .map(|(name, hex)| {
            let s = hex.split_whitespace().filter_map(|h| char::from_u32(u32::from_str_radix(h, 16).ok()?));
            (name, s.collect())
        })
        .collect()
});

fn glyph_name_to_text(name: &str) -> Option<String> {
    let base = name.split('.').next().filter(|s| !s.is_empty())?;
    let one = |part: &str| -> Option<String> {
        if let Some(s) = GLYPH_NAMES.get(part) {
            return Some(s.clone());
        }
        let hex = part.strip_prefix("uni").or_else(|| part.strip_prefix('u'))?;
        if !(4..=6).contains(&hex.len()) {
            return None;
        }
        Some(char::from_u32(u32::from_str_radix(hex, 16).ok()?)?.to_string())
    };
    base.split('_').map(one).collect()
}

/// Spaces, hyphens and ligatures have variants that nobody can type or tell apart.
fn normalize(s: String) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\0' => {}
            '\u{a0}' | '\t' | '\r' | '\n' => out.push(' '),
            '\u{ad}' => out.push('-'),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            c => out.push(c),
        }
    }
    out
}

#[derive(Default)]
struct CMap {
    /// (number of bytes, low, high)
    codespaces: Vec<(usize, u32, u32)>,
    text: HashMap<u32, String>,
    cids: HashMap<u32, u32>,
}

fn be(bytes: &[u8]) -> u32 {
    bytes.iter().take(4).fold(0, |v, b| v << 8 | *b as u32)
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    if units.is_empty() && !bytes.is_empty() {
        return (bytes[0] as char).to_string();
    }
    String::from_utf16_lossy(&units)
}

impl CMap {
    fn parse(data: &[u8]) -> Self {
        let mut map = CMap::default();
        let mut lx = Lexer::new(data);
        let mut args: Vec<Token> = vec![];
        while let Some(l) = lx.next_lexeme() {
            let k = match l {
                Lexeme::Operand(t) => {
                    args.push(t);
                    continue;
                }
                Lexeme::Keyword(k) => k,
            };
            match &k[..] {
                b"endcodespacerange" => {
                    for c in args.as_chunks::<2>().0 {
                        if let [Token::Str(lo), Token::Str(hi)] = c {
                            map.codespaces.push((lo.len().clamp(1, 4), be(lo), be(hi)));
                        }
                    }
                }
                b"endbfchar" => {
                    for c in args.as_chunks::<2>().0 {
                        if let [Token::Str(code), Token::Str(to)] = c {
                            map.text.insert(be(code), normalize(utf16(to)));
                        }
                    }
                }
                b"endbfrange" => {
                    for c in args.as_chunks::<3>().0 {
                        let [Token::Str(lo), Token::Str(hi), to] = c else { continue };
                        let (lo, hi) = (be(lo), be(hi));
                        for code in lo..=hi.min(lo.saturating_add(0xFFFF)) {
                            let i = code - lo;
                            let text = match to {
                                Token::Str(s) => {
                                    let mut s = s.clone();
                                    let Some((_, last)) = s.split_last_chunk_mut::<2>() else { break };
                                    *last = u16::from_be_bytes(*last).wrapping_add(i as u16).to_be_bytes();
                                    utf16(&s)
                                }
                                Token::Array(a) => match a.get(i as usize) {
                                    Some(Token::Str(s)) => utf16(s),
                                    _ => break,
                                },
                                _ => break,
                            };
                            map.text.insert(code, normalize(text));
                        }
                    }
                }
                b"endcidchar" => {
                    for c in args.as_chunks::<2>().0 {
                        if let [Token::Str(code), Token::Num(cid)] = c {
                            map.cids.insert(be(code), *cid as u32);
                        }
                    }
                }
                b"endcidrange" => {
                    for c in args.as_chunks::<3>().0 {
                        if let [Token::Str(lo), Token::Str(hi), Token::Num(cid)] = c {
                            let (lo, hi) = (be(lo), be(hi));
                            for code in lo..=hi.min(lo.saturating_add(0xFFFF)) {
                                map.cids.insert(code, *cid as u32 + (code - lo));
                            }
                        }
                    }
                }
                _ => {}
            }
            args.clear();
        }
        map
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub serif: bool,
    pub mono: bool,
    pub bold: bool,
    pub italic: bool,
}

enum Codes {
    /// One byte per character.
    Simple,
    /// Composite font: code lengths, and code → CID unless it is the identity.
    Composite { spaces: Vec<(usize, u32, u32)>, cids: Option<HashMap<u32, u32>> },
}

pub struct Font {
    /// PostScript name without the subset prefix.
    pub name: String,
    /// Where the PDF has it, if other pages could use it as well.
    pub object: Option<lopdf::ObjectId>,
    pub style: Style,
    /// Fractions of the font size.
    pub ascent: f64,
    pub descent: f64,
    /// How far italic letters lean to the right, as a part of their height.
    pub slant: f64,
    /// False for exotic fonts we cannot decode; their text is left alone.
    pub supported: bool,
    /// The letters are drawings of any size, so nobody knows how high they are.
    pub is_drawn: bool,
    codes: Codes,
    text: HashMap<u32, String>,
    /// 1/1000 em, by code (simple) or CID (composite).
    widths: HashMap<u32, f64>,
    default_width: f64,
    /// Codes whose width is certain although the PDF has no widths; `None` means
    /// it has them, so all are.
    certain: Option<HashSet<u32>>,
    encode: OnceLock<HashMap<char, u32>>,
    /// Codes known to have a glyph; `None` means every encoded code does.
    drawable: Option<HashSet<u32>>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Code {
    pub code: u32,
    pub len: u8,
}

impl Code {
    /// The space between words (`Tw`) is only added to this code, whatever it shows.
    pub fn takes_word_space(self) -> bool {
        self.len == 1 && self.code == 32
    }
}

pub const UNKNOWN: &str = "\u{FFFD}";

impl Font {
    pub fn load(doc: &Document, dict: &Dictionary, std: &StdWidths) -> Font {
        let subtype = name_of(doc.look(dict, b"Subtype")).unwrap_or_default();
        let composite = subtype == "Type0";
        let descendant = if composite {
            match doc.look(dict, b"DescendantFonts") {
                Some(Object::Array(a)) => a.first().and_then(|o| doc.dict(o)),
                _ => None,
            }
        } else {
            None
        };
        let main = descendant.unwrap_or(dict);
        let desc = doc.look(main, b"FontDescriptor").and_then(|o| doc.dict(o));

        let full = name_of(doc.look(dict, b"BaseFont")).unwrap_or_default();
        let tagged = full.len() > 7
            && full.as_bytes()[6] == b'+'
            && full.as_bytes()[..6].iter().all(u8::is_ascii_uppercase);
        let name = if tagged { full[7..].to_string() } else { full };

        let flags = desc.and_then(|d| num_of(doc.look(d, b"Flags"))).unwrap_or(0.0) as i64;
        let lower = name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        let style = Style {
            mono: flags & 1 != 0 || has(&["courier", "mono", "consol", "menlo"]),
            serif: flags & 2 != 0
                || has(&["times", "serif", "georgia", "garamond", "roman", "cmr", "cambria", "palatino"])
                    && !has(&["sans"]),
            italic: flags & 64 != 0 || has(&["italic", "oblique"]),
            bold: flags & (1 << 18) != 0 || has(&["bold", "black", "heavy"]),
        };
        // Some files say 0 or half of what it is.
        let angle = desc.and_then(|d| num_of(doc.look(d, b"ItalicAngle"))).unwrap_or(0.0);
        let slant = if style.italic { angle.abs().clamp(12.0, 20.0).to_radians().tan() } else { 0.0 };
        // Some programs forget the minus of the descent.
        let metric = |key: &[u8], default: f64, lo: f64, hi: f64| {
            let v = desc.and_then(|d| num_of(doc.look(d, key))).unwrap_or(0.0) / 1000.0;
            let v = if key == b"Descent" { -v.abs() } else { v };
            if v.abs() < 0.05 { default } else { v.clamp(lo, hi) }
        };

        let mut font = Font {
            object: None,
            style,
            ascent: metric(b"Ascent", 0.85, 0.5, 1.1),
            descent: metric(b"Descent", -0.22, -0.5, 0.0),
            slant,
            supported: true,
            is_drawn: subtype == "Type3",
            codes: Codes::Simple,
            text: HashMap::new(),
            widths: HashMap::new(),
            default_width: 0.0,
            certain: None,
            encode: OnceLock::new(),
            drawable: None,
            name,
        };
        let to_unicode =
            doc.look(dict, b"ToUnicode").and_then(|o| doc.stream_data(o)).map(|d| CMap::parse(&d));
        let program = |key: &[u8]| desc.and_then(|d| doc.look(d, key)).and_then(|o| doc.stream_data(o));

        if composite {
            font.load_composite(doc, dict, main, to_unicode);
        } else {
            font.load_simple(doc, dict, desc, &subtype, to_unicode, std, &program);
        }

        // Which glyphs are really there? Subset fonts contain only the letters
        // the document used, whatever their encoding claims.
        if is_embedded(desc) || subtype == "Type3" {
            let mut known: HashSet<u32> = font.text.keys().copied().collect();
            if tagged && !composite && !dict.has(b"ToUnicode") {
                known = desc
                    .and_then(|d| doc.look(d, b"CharSet"))
                    .and_then(|o| o.as_str().ok())
                    .map(|s| {
                        let listed: HashSet<String> = String::from_utf8_lossy(s)
                            .split('/')
                            .filter_map(|n| glyph_name_to_text(n.trim()))
                            .collect();
                        font.text.iter().filter(|(_, t)| listed.contains(*t)).map(|(c, _)| *c).collect()
                    })
                    .unwrap_or_default();
            }
            if let Some(data) = program(b"FontFile2")
                && let Ok(face) = ttf_parser::Face::parse(&data, 0)
            {
                let identity = match doc.look(main, b"CIDToGIDMap") {
                    None => true,
                    o => name_of(o).is_some_and(|n| n == "Identity"),
                };
                known.retain(|code| {
                    let Some(text) = font.text.get(code) else { return false };
                    if text.trim().is_empty() || composite && !identity {
                        return true;
                    }
                    let gid = if composite {
                        Some(ttf_parser::GlyphId(font.cid(*code) as u16))
                    } else {
                        simple_truetype_glyph(&face, *code, text)
                    };
                    gid.is_some_and(|g| face.glyph_bounding_box(g).is_some())
                });
            }
            font.drawable = Some(known);
        }
        font
    }

    fn load_composite(
        &mut self,
        doc: &Document,
        dict: &Dictionary,
        main: &Dictionary,
        to_unicode: Option<CMap>,
    ) {
        let mut spaces = vec![(2, 0, 0xFFFF)];
        let mut cids = None;
        match doc.look(dict, b"Encoding") {
            Some(Object::Name(n)) if n == b"Identity-H" => {}
            Some(o @ Object::Stream(s)) => {
                let map = doc.stream_data(o).map(|d| CMap::parse(&d)).unwrap_or_default();
                let vertical = num_of(doc.look(&s.dict, b"WMode")).unwrap_or(0.0) != 0.0;
                self.supported = !vertical && !map.codespaces.is_empty() && !s.dict.has(b"UseCMap");
                spaces = map.codespaces;
                cids = Some(map.cids);
            }
            _ => self.supported = false,
        }
        self.codes = Codes::Composite { spaces, cids };
        self.default_width = num_of(doc.look(main, b"DW")).unwrap_or(1000.0);
        if let Some(Object::Array(w)) = doc.look(main, b"W") {
            let mut it = w.iter().map(|o| doc.deref(o));
            while let (Some(first), Some(second)) = (it.next(), it.next()) {
                let Some(first) = num_of(Some(first)).map(|n| n as u32) else { break };
                if let Object::Array(list) = second {
                    for (i, w) in list.iter().enumerate() {
                        if let Some(w) = num_of(Some(doc.deref(w))) {
                            self.widths.insert(first.saturating_add(i as u32), w);
                        }
                    }
                } else {
                    let (Some(last), Some(w)) = (num_of(Some(second)), num_of(it.next())) else { break };
                    for c in first..=(last as u32).min(first.saturating_add(0xFFFF)) {
                        self.widths.insert(c, w);
                    }
                }
            }
        }
        self.text = to_unicode.map(|m| m.text).unwrap_or_default();
    }

    #[allow(clippy::too_many_arguments)]
    fn load_simple(
        &mut self,
        doc: &Document,
        dict: &Dictionary,
        desc: Option<&Dictionary>,
        subtype: &str,
        to_unicode: Option<CMap>,
        std: &StdWidths,
        program: &dyn Fn(&[u8]) -> Option<Vec<u8>>,
    ) {
        let encoding = doc.look(dict, b"Encoding");
        let named = |n: &str| match n {
            "WinAnsiEncoding" => Some(&*WIN),
            "MacRomanEncoding" => Some(&*MAC),
            "StandardEncoding" => Some(&*STD),
            _ => None,
        };
        let enc_dict = encoding.and_then(|o| doc.dict(o));
        let base = name_of(encoding)
            .or_else(|| enc_dict.and_then(|d| name_of(doc.look(d, b"BaseEncoding"))))
            .and_then(|n| named(&n));

        let built_in = if base.is_none() { built_in_encoding(program) } else { None };
        if let Some(b) = built_in {
            self.text = b;
        } else {
            let t = base.unwrap_or(if subtype == "TrueType" { &WIN } else { &STD });
            let t = t.iter().enumerate();
            self.text = t.filter_map(|(c, ch)| Some((c as u32, normalize((*ch)?.to_string())))).collect();
        }
        if let Some(Object::Array(diff)) = enc_dict.and_then(|d| doc.look(d, b"Differences")) {
            let mut code = 0u32;
            for o in diff {
                match doc.deref(o) {
                    Object::Name(n) => {
                        match glyph_name_to_text(&String::from_utf8_lossy(n)) {
                            Some(t) => self.text.insert(code, normalize(t)),
                            None => self.text.remove(&code),
                        };
                        code = code.saturating_add(1);
                    }
                    o => code = num_of(Some(o)).unwrap_or(0.0) as u32,
                }
            }
        }
        if let Some(map) = to_unicode {
            self.text.extend(map.text);
        }

        // Type 3 widths use the font's own glyph space instead of 1/1000 em.
        let unit = match doc.look(dict, b"FontMatrix") {
            Some(Object::Array(m)) if subtype == "Type3" => {
                m.first().and_then(|o| num_of(Some(o))).unwrap_or(0.001) * 1000.0
            }
            _ => 1.0,
        };
        self.default_width = desc.and_then(|d| num_of(doc.look(d, b"MissingWidth"))).unwrap_or(0.0);
        let first = num_of(doc.look(dict, b"FirstChar")).unwrap_or(0.0) as u32;
        if let Some(Object::Array(w)) = doc.look(dict, b"Widths") {
            for (i, w) in w.iter().enumerate() {
                if let Some(w) = num_of(Some(doc.deref(w))) {
                    self.widths.insert(first.saturating_add(i as u32), w * unit);
                }
            }
        } else {
            let table = std.get(self.standard_name());
            // Every program has the standard fonts. All others are only similar to one.
            let is_standard = !is_embedded(desc) && self.name == self.standard_name();
            let mut certain = HashSet::new();
            for (code, t) in &self.text {
                let Some(w) = t.chars().next().and_then(|c| table?.get(&c)) else { continue };
                self.widths.insert(*code, *w);
                // Two letters in one are not as wide as the first of them.
                if is_standard && t.chars().count() == 1 {
                    certain.insert(*code);
                }
            }
            self.certain = Some(certain);
        }
    }

    /// Its letters stand for something else, such as bullets.
    pub fn has_symbols(&self) -> bool {
        ["Symbol", "Wingdings", "Webdings", "Dingbats"].iter().any(|n| self.name.contains(n))
    }

    /// The standard font with the same metrics or, failing that, a similar look.
    pub fn standard_name(&self) -> &'static str {
        let s = self.style;
        let family = if s.mono { 8 } else if s.serif { 4 } else { 0 };
        crate::pdfium::STANDARD_FONTS[family + s.bold as usize + 2 * s.italic as usize]
    }

    fn cid(&self, code: u32) -> u32 {
        match &self.codes {
            Codes::Composite { cids: Some(m), .. } => m.get(&code).copied().unwrap_or(0),
            _ => code,
        }
    }

    pub fn decode(&self, bytes: &[u8]) -> Vec<Code> {
        let Codes::Composite { spaces, .. } = &self.codes else {
            return bytes.iter().map(|b| Code { code: *b as u32, len: 1 }).collect();
        };
        let shortest = spaces.iter().map(|s| s.0).min().unwrap_or(2);
        let mut out = vec![];
        let mut rest = bytes;
        while !rest.is_empty() {
            let len = (1..=4.min(rest.len()))
                .find(|n| {
                    let v = be(&rest[..*n]);
                    spaces.iter().any(|(l, lo, hi)| l == n && (*lo..=*hi).contains(&v))
                })
                .unwrap_or(shortest.min(rest.len()));
            out.push(Code { code: be(&rest[..len]), len: len as u8 });
            rest = &rest[len..];
        }
        out
    }

    /// Text of a code; [`UNKNOWN`] if the PDF does not say.
    pub fn text(&self, code: Code) -> &str {
        self.text.get(&code.code).map(|s| &s[..]).filter(|s| !s.is_empty()).unwrap_or(UNKNOWN)
    }

    /// Advance in 1/1000 of the font size.
    pub fn width(&self, code: Code) -> f64 {
        self.widths.get(&self.cid(code.code)).copied().unwrap_or(self.default_width)
    }

    /// Whether the width is not just a guess. Otherwise nobody knows for certain
    /// where the letters behind it are.
    pub fn is_width_certain(&self, code: Code) -> bool {
        self.certain.as_ref().is_none_or(|c| c.contains(&code.code))
    }

    /// Remember that the document draws this code, so its glyph must exist.
    pub fn mark_used(&mut self, code: Code) {
        if let Some(d) = &mut self.drawable {
            d.insert(code.code);
        }
    }

    /// Code for a character, if this font can encode *and* draw it.
    pub fn encode(&self, ch: char) -> Option<Code> {
        let map = self.encode.get_or_init(|| {
            let mut m: HashMap<char, u32> = HashMap::new();
            for (code, text) in &self.text {
                let mut it = text.chars();
                let (Some(c), None) = (it.next(), it.next()) else { continue };
                // Without a width the next letter would land on top of it.
                let has_width = self.width(Code { code: *code, len: 1 }) > 0.0;
                let ok = has_width && self.drawable.as_ref().is_none_or(|d| d.contains(code));
                if ok {
                    m.entry(c).and_modify(|old| *old = (*old).min(*code)).or_insert(*code);
                }
            }
            m
        });
        let code = *map.get(&ch)?;
        let len = match &self.codes {
            Codes::Simple => 1,
            Codes::Composite { spaces, .. } => {
                spaces.iter().find(|(_, lo, hi)| (*lo..=*hi).contains(&code))?.0
            }
        };
        Some(Code { code, len: len as u8 })
    }
}

/// Whether the PDF brings the font along.
fn is_embedded(descriptor: Option<&Dictionary>) -> bool {
    descriptor.is_some_and(|d| [&b"FontFile"[..], b"FontFile2", b"FontFile3"].iter().any(|k| d.has(k)))
}

fn simple_truetype_glyph(face: &ttf_parser::Face, code: u32, text: &str) -> Option<ttf_parser::GlyphId> {
    let cmap = face.tables().cmap?;
    let ch = text.chars().next()? as u32;
    cmap.subtables.into_iter().find_map(|t| {
        let candidates = if t.is_unicode() { [ch, 0xF000 + code, code] } else { [code, 0xF000 + code, code] };
        candidates.into_iter().find_map(|c| t.glyph_index(c).filter(|g| g.0 != 0))
    })
}

/// Encoding stored inside a Type 1 or CFF font program.
fn built_in_encoding(program: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Option<HashMap<u32, String>> {
    let mut out = HashMap::new();
    if let Some(data) = program(b"FontFile") {
        // "dup 65 /A put" lines in the clear-text header.
        let end = data.windows(5).position(|w| w == b"eexec").unwrap_or(data.len());
        let header = String::from_utf8_lossy(&data[..end]).replace('/', " /");
        let words: Vec<&str> = header.split_whitespace().collect();
        for w in words.windows(4) {
            if let ["dup", code, name, "put"] = w
                && let (Ok(code), Some(name)) = (code.parse::<u32>(), name.strip_prefix('/'))
                && let Some(t) = glyph_name_to_text(name)
            {
                out.insert(code, normalize(t));
            }
        }
    } else if let Some(data) = program(b"FontFile3")
        && let Some(cff) = ttf_parser::cff::Table::parse(&data)
    {
        for code in 0..=255u8 {
            if let Some(t) =
                cff.glyph_index(code).and_then(|g| cff.glyph_name(g)).and_then(glyph_name_to_text)
            {
                out.insert(code as u32, normalize(t));
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_tables_line_up() {
        assert_eq!(MAC_80_FF.chars().count(), 128);
        assert_eq!(STD_A0_FF.chars().count(), 96);
        assert_eq!(WIN_80_9F.chars().count(), 32);
        assert_eq!((WIN[0x80], WIN[0x9F], WIN[0xE4]), (Some('€'), Some('Ÿ'), Some('ä')));
        assert_eq!((MAC[0x8A], MAC[0xCA], MAC[0xFF]), (Some('ä'), Some('\u{a0}'), Some('ˇ')));
        assert_eq!((STD[0xAE], STD[0xD0], STD[0xE1], STD[0xFB]), (Some('ﬁ'), Some('—'), Some('Æ'), Some('ß')));
    }

    #[test]
    fn glyph_names() {
        let t = |n| glyph_name_to_text(n);
        assert_eq!(t("adieresis").as_deref(), Some("ä"));
        assert_eq!(t("uni20AC").as_deref(), Some("€"));
        assert_eq!(t("f_i.alt").as_deref(), Some("fi"));
        assert_eq!(t("g123"), None);
        assert_eq!(t(".notdef"), None);
    }

    #[test]
    fn cmap_ranges() {
        let m = CMap::parse(
            b"1 begincodespacerange <0000> <FFFF> endcodespacerange \
              2 beginbfrange <0001> <0003> <0041> <0005> <0006> [<00660069> <00A0>] endbfrange \
              1 beginbfchar <0009> <D83DDE00> endbfchar",
        );
        assert_eq!(m.codespaces, [(2, 0, 0xFFFF)]);
        assert_eq!(m.text[&3], "C");
        assert_eq!(m.text[&5], "fi");
        assert_eq!(m.text[&6], " ");
        assert_eq!(m.text[&9], "😀");
    }
}
