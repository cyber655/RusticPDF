//! Filling in forms. A field has its value and, for every place where it is
//! shown, a small drawing of that. Both are written, so that every program and
//! every printer shows the same.

use crate::document::{Pdf, Resolve, name_of, num_of};
use crate::font::Font;
use crate::lexer::{Token, fmt_num, parse};
use crate::pdfium::StdWidths;
use crate::scene::Bounds;
use anyhow::{Context, Result, bail};
use lopdf::{Dictionary, Object, ObjectId, Stream, decode_text_string, dictionary, text_string};
use std::fmt::Write as _;

/// Fields can be nested. Damaged files may even do so in circles.
const MAX_DEPTH: usize = 32;
/// Space between two lines, in parts of the font size.
const LEADING: f64 = 1.15;
/// Text of fields that choose the size themselves.
const SMALLEST: f64 = 4.0;
const USUAL: f64 = 12.0;

/// Bits of the field flags.
const READ_ONLY: i64 = 1;
const MULTILINE: i64 = 1 << 12;
const PASSWORD: i64 = 1 << 13;
const NO_TOGGLE_TO_OFF: i64 = 1 << 14;
const RADIO: i64 = 1 << 15;
const PUSH_BUTTON: i64 = 1 << 16;
const COMBO: i64 = 1 << 17;
const EDITABLE: i64 = 1 << 18;
const COMB: i64 = 1 << 24;
/// Bits of the annotation flags: hidden, not on the screen, read only and locked.
const HIDDEN: i64 = 1 << 1 | 1 << 5;
const LOCKED: i64 = 1 << 6 | 1 << 9;

/// A place on a page where a field is filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    /// The place itself.
    pub widget: ObjectId,
    /// What it belongs to. Several places can show the same field.
    field: ObjectId,
    pub name: String,
    /// In page space.
    pub area: Bounds,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text { value: String, is_multiline: bool, is_password: bool, max_len: Option<usize> },
    /// A box to tick, or one of several of which only one can be on.
    Tick { is_on: bool, is_radio: bool },
    /// What is shown and what is stored, for each option.
    Choice { value: String, options: Vec<(String, String)>, is_editable: bool },
}

/// The value of a field or one above it.
fn inherited<'a>(pdf: &'a Pdf, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    let mut at = dict;
    for _ in 0..MAX_DEPTH {
        if let Some(found) = pdf.doc.look(at, key) {
            return Some(found);
        }
        at = pdf.doc.dict(at.get(b"Parent").ok()?)?;
    }
    None
}

/// The same, or else what the form has for all fields.
fn default_of<'a>(pdf: &'a Pdf, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    inherited(pdf, dict, key).or_else(|| pdf.doc.look(form(pdf)?, key))
}

fn form(pdf: &Pdf) -> Option<&Dictionary> {
    pdf.doc.look(pdf.doc.catalog().ok()?, b"AcroForm").and_then(|o| pdf.doc.dict(o))
}

fn dict_of(pdf: &Pdf, id: ObjectId) -> Option<&Dictionary> {
    pdf.doc.objects.get(&id).and_then(|o| o.as_dict().ok())
}

fn whole(o: Option<&Object>) -> i64 {
    num_of(o).unwrap_or(0.0) as i64
}

fn string_of(pdf: &Pdf, o: &Object) -> String {
    match pdf.doc.deref(o) {
        Object::Array(all) => all.iter().map(|o| string_of(pdf, o)).collect::<Vec<_>>().join(", "),
        Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
        o => decode_text_string(o).unwrap_or_default(),
    }
}

/// The places on a page that can be filled in, in the order of the file.
pub fn fields(pdf: &Pdf, page: ObjectId) -> Vec<Field> {
    let Some(Object::Array(all)) = pdf.doc.look(pdf.page_dict(page), b"Annots") else { return vec![] };
    all.iter().filter_map(|o| o.as_reference().ok()).filter_map(|id| read(pdf, id)).collect()
}

fn read(pdf: &Pdf, widget: ObjectId) -> Option<Field> {
    let dict = dict_of(pdf, widget)?;
    if name_of(pdf.doc.look(dict, b"Subtype"))? != "Widget" {
        return None;
    }
    let flags = whole(inherited(pdf, dict, b"Ff"));
    if whole(pdf.doc.look(dict, b"F")) & (HIDDEN | LOCKED) != 0 || flags & READ_ONLY != 0 {
        return None;
    }
    let field = owner(pdf, widget);
    let value = || inherited(pdf, dict, b"V").map(|v| string_of(pdf, v)).unwrap_or_default();
    let kind = match &name_of(inherited(pdf, dict, b"FT"))?[..] {
        "Tx" => Kind::Text {
            value: value().replace("\r\n", "\n").replace('\r', "\n"),
            is_multiline: flags & MULTILINE != 0,
            is_password: flags & PASSWORD != 0,
            max_len: num_of(inherited(pdf, dict, b"MaxLen")).filter(|n| *n >= 1.0).map(|n| n as usize),
        },
        "Btn" if flags & PUSH_BUTTON == 0 => {
            let state = name_of(pdf.doc.look(dict, b"AS")).unwrap_or_else(value);
            Kind::Tick { is_on: state == on_state(pdf, dict), is_radio: flags & RADIO != 0 }
        }
        "Ch" => {
            let options = options(pdf, dict);
            let stored = value();
            let shown = options.iter().find(|(_, s)| *s == stored).map(|(shown, _)| shown.clone());
            let is_editable = flags & COMBO != 0 && flags & EDITABLE != 0;
            Kind::Choice { value: shown.unwrap_or(stored), options, is_editable }
        }
        // A button that does something, or a signature with a certificate.
        _ => return None,
    };
    let name = pdf.doc.look(dict_of(pdf, field)?, b"T").map(|t| string_of(pdf, t)).unwrap_or_default();
    Some(Field { widget, field, name, area: rect(pdf, dict)?, kind })
}

/// The field that has the value: the first one with a name of its own.
fn owner(pdf: &Pdf, widget: ObjectId) -> ObjectId {
    let mut at = widget;
    for _ in 0..MAX_DEPTH {
        let Some(dict) = dict_of(pdf, at).filter(|d| !d.has(b"T")) else { return at };
        let Ok(parent) = dict.get(b"Parent").and_then(|p| p.as_reference()) else { return at };
        at = parent;
    }
    widget
}

fn rect(pdf: &Pdf, dict: &Dictionary) -> Option<Bounds> {
    let n: Vec<f64> = pdf.doc.look(dict, b"Rect")?.as_array().ok()?.iter().filter_map(|o| num_of(Some(pdf.doc.deref(o)))).collect();
    let [x0, y0, x1, y1] = n[..] else { return None };
    let area = Bounds { x0: x0.min(x1), y0: y0.min(y1), x1: x0.max(x1), y1: y0.max(y1) };
    (area.x1 - area.x0 > 0.5 && area.y1 - area.y0 > 0.5).then_some(area)
}

fn options(pdf: &Pdf, dict: &Dictionary) -> Vec<(String, String)> {
    let Some(Object::Array(all)) = inherited(pdf, dict, b"Opt") else { return vec![] };
    let option = |o: &Object| match pdf.doc.deref(o) {
        Object::Array(pair) if pair.len() > 1 => (string_of(pdf, &pair[1]), string_of(pdf, &pair[0])),
        o => (string_of(pdf, o), string_of(pdf, o)),
    };
    all.iter().map(option).collect()
}

/// What the drawings of a box to tick are called when it is on.
fn on_state(pdf: &Pdf, widget: &Dictionary) -> String {
    drawn_state(pdf, widget).unwrap_or_else(|| "Yes".into())
}

fn drawn_state(pdf: &Pdf, widget: &Dictionary) -> Option<String> {
    let looks = pdf.doc.dict(pdf.doc.look(widget, b"AP")?)?;
    let Object::Dictionary(states) = pdf.doc.look(looks, b"N")? else { return None };
    states.iter().map(|(name, _)| String::from_utf8_lossy(name).into_owned()).find(|n| n != "Off")
}

/// All places that show the same field.
fn places(pdf: &Pdf, field: &Field) -> Vec<ObjectId> {
    let kids = dict_of(pdf, field.field).and_then(|d| pdf.doc.look(d, b"Kids")).and_then(|k| k.as_array().ok());
    let kids = kids.into_iter().flatten().filter_map(|o| o.as_reference().ok());
    let mut out: Vec<ObjectId> = kids.filter(|id| dict_of(pdf, *id).is_some_and(|d| !d.has(b"T"))).collect();
    if !out.contains(&field.widget) {
        out.push(field.widget);
    }
    out
}

/// Change entries of an object. `None` takes one away.
fn change(pdf: &mut Pdf, id: ObjectId, entries: Vec<(&str, Option<Object>)>) {
    let Some(mut dict) = dict_of(pdf, id).cloned() else { return };
    for (key, value) in entries {
        match value {
            Some(value) => dict.set(key, value),
            None => {
                dict.remove(key.as_bytes());
            }
        }
    }
    pdf.set(id, dict);
}

/// The pages with these places have to be drawn again.
fn finish(pdf: &mut Pdf, places: &[ObjectId]) {
    let shows = |page: &ObjectId| {
        let annotations = pdf.doc.look(pdf.page_dict(*page), b"Annots").and_then(|a| a.as_array().ok());
        annotations.is_some_and(|all| all.iter().any(|o| o.as_reference().is_ok_and(|id| places.contains(&id))))
    };
    let pages: Vec<ObjectId> = pdf.pages().iter().copied().filter(shows).collect();
    pages.into_iter().for_each(|p| pdf.touch(p));
    remove_xfa(pdf);
}

/// Take a field or a note out of the file. What it belongs to, such as the field
/// that has the value, goes as well if it is not shown in another place.
pub(crate) fn remove(pdf: &mut Pdf, place: ObjectId) {
    let mut next = Some(place);
    while let Some(id) = next {
        let Some(dict) = dict_of(pdf, id) else { return };
        let parent = dict.get(b"Parent").and_then(|p| p.as_reference()).ok();
        // Emptied, because other parts of the file may still refer to it.
        pdf.set(id, Object::Null);
        let is_left_over = |d: &Dictionary| {
            // Damaged files could name a page here, which has to stay.
            let kind = name_of(pdf.doc.look(d, b"Type"));
            let is_needed = matches!(kind.as_deref(), Some("Page" | "Pages" | "Catalog"));
            let kids = pdf.doc.look(d, b"Kids").and_then(|k| k.as_array().ok());
            !is_needed && kids.is_none_or(|k| k.iter().all(|o| matches!(pdf.doc.deref(o), Object::Null)))
        };
        next = parent.filter(|p| dict_of(pdf, *p).is_some_and(is_left_over));
    }
}

/// Some forms have all values a second time. Programs that know this would show
/// the old ones, and what was removed would still be in the file.
pub(crate) fn remove_xfa(pdf: &mut Pdf) {
    let Some(mut form) = form(pdf).filter(|f| f.has(b"XFA")).cloned() else { return };
    form.remove(b"XFA");
    let Ok(root) = pdf.doc.trailer.get(b"Root").and_then(|r| r.as_reference()) else { return };
    let Ok(mut catalog) = pdf.doc.catalog().cloned() else { return };
    match catalog.get(b"AcroForm").and_then(|f| f.as_reference()) {
        Ok(id) => pdf.set(id, form),
        Err(_) => {
            catalog.set("AcroForm", form);
            pdf.set(root, catalog);
        }
    }
}

/// Tick a box, or take the tick away.
pub fn tick(pdf: &mut Pdf, field: &Field) -> Result<()> {
    let Kind::Tick { is_on, is_radio } = field.kind else { bail!("This field has no box to tick") };
    let dict = dict_of(pdf, field.widget).context("This field is damaged")?;
    if is_on && is_radio && whole(inherited(pdf, dict, b"Ff")) & NO_TOGGLE_TO_OFF != 0 {
        // One of them always has to be on.
        return Ok(());
    }
    let new = if is_on { "Off".to_string() } else { on_state(pdf, dict) };
    let places = places(pdf, field);
    for place in &places {
        let Some(dict) = dict_of(pdf, *place).cloned() else { continue };
        let own = on_state(pdf, &dict);
        let mut entries = vec![("AS", Some(name(if own == new { &own } else { "Off" })))];
        if own == new && drawn_state(pdf, &dict).is_none() {
            let look = ticked(pdf, &dict, is_radio).context("This field is damaged")?;
            entries.push(("AP", Some(dictionary! { "N" => dictionary! { own => look } }.into())));
        }
        if *place != field.field {
            entries.push(("V", None));
        }
        change(pdf, *place, entries);
    }
    change(pdf, field.field, vec![("V", Some(name(&new)))]);
    finish(pdf, &places);
    Ok(())
}

fn name(s: &str) -> Object {
    Object::Name(s.as_bytes().to_vec())
}

/// Fill in text, or choose an option by what is shown for it.
pub fn fill(pdf: &mut Pdf, std: &StdWidths, field: &Field, text: &str) -> Result<()> {
    let stored = match &field.kind {
        Kind::Text { .. } => text,
        Kind::Choice { options, .. } => options.iter().find(|(shown, _)| shown == text).map_or(text, |(_, stored)| stored),
        Kind::Tick { .. } => bail!("This field takes no text"),
    };
    let places = places(pdf, field);
    for place in &places {
        let look = Writer::new(pdf, std, *place, text)?.draw(field, text)?;
        let mut entries = vec![("AP", Some(dictionary! { "N" => look }.into()))];
        if *place != field.field {
            entries.push(("V", None));
        }
        change(pdf, *place, entries);
    }
    // The other two are the same value with a style, and the number of the option.
    change(pdf, field.field, vec![("V", Some(text_string(stored))), ("RV", None), ("I", None)]);
    finish(pdf, &places);
    Ok(())
}

// ---- drawing -------------------------------------------------------------

/// Background and border of a field, and the space inside.
struct Frame {
    width: f64,
    height: f64,
    /// Width of the border.
    border: f64,
    /// Turns what is drawn, if the field is on its side.
    matrix: [f64; 6],
    content: String,
}

impl Frame {
    fn new(pdf: &Pdf, dict: &Dictionary) -> Option<Frame> {
        let area = rect(pdf, dict)?;
        let (w, h) = (area.x1 - area.x0, area.y1 - area.y0);
        let look = pdf.doc.look(dict, b"MK").and_then(|o| pdf.doc.dict(o));
        let look = |key: &[u8]| look.and_then(|d| pdf.doc.look(d, key));
        let (width, height, matrix) = match whole(look(b"R")).rem_euclid(360) {
            90 => (h, w, [0.0, 1.0, -1.0, 0.0, w, 0.0]),
            180 => (w, h, [-1.0, 0.0, 0.0, -1.0, w, h]),
            270 => (h, w, [0.0, -1.0, 1.0, 0.0, 0.0, h]),
            _ => (w, h, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        };
        let style = pdf.doc.look(dict, b"BS").and_then(|o| pdf.doc.dict(o));
        let border = look(b"BC").and_then(|c| color(pdf, c, true));
        let thickness = style.and_then(|s| num_of(pdf.doc.look(s, b"W"))).unwrap_or(1.0).clamp(0.0, 20.0);
        let mut content = String::new();
        if let Some(back) = look(b"BG").and_then(|c| color(pdf, c, false)) {
            let _ = writeln!(content, "q {back} 0 0 {} {} re f Q", fmt_num(width), fmt_num(height));
        }
        if let Some(color) = border.as_ref().filter(|_| thickness > 0.0) {
            let (half, line) = (fmt_num(thickness / 2.0), fmt_num(thickness));
            let is_underline = style.and_then(|s| name_of(pdf.doc.look(s, b"S"))).as_deref() == Some("U");
            let path = if is_underline {
                format!("0 {half} m {} {half} l", fmt_num(width))
            } else {
                format!("{half} {half} {} {} re", fmt_num(width - thickness), fmt_num(height - thickness))
            };
            let _ = writeln!(content, "q {color} {line} w {path} S Q");
        }
        Some(Frame { width, height, border: if border.is_some() { thickness } else { 0.0 }, matrix, content })
    }

    fn store(self, pdf: &mut Pdf, resources: Dictionary) -> ObjectId {
        let dict = dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), self.width.into(), self.height.into()],
            "Matrix" => self.matrix.map(Object::from).to_vec(), "Resources" => resources,
        };
        let mut stream = Stream::new(dict, self.content.into_bytes());
        let _ = stream.compress();
        pdf.add(stream)
    }
}

/// The operator for a color. `None` if there is no color.
fn color(pdf: &Pdf, o: &Object, is_line: bool) -> Option<String> {
    let parts: Vec<String> = o.as_array().ok()?.iter().filter_map(|o| num_of(Some(pdf.doc.deref(o)))).map(fmt_num).collect();
    let operator = match (parts.len(), is_line) {
        (1, false) => "g",
        (1, true) => "G",
        (3, false) => "rg",
        (3, true) => "RG",
        (4, false) => "k",
        (4, true) => "K",
        _ => return None,
    };
    Some(format!("{} {operator}", parts.join(" ")))
}

/// A box with a tick, for files that come without a drawing of it.
fn ticked(pdf: &mut Pdf, dict: &Dictionary, is_radio: bool) -> Option<ObjectId> {
    let mut frame = Frame::new(pdf, dict)?;
    let size = frame.width.min(frame.height) * 0.5;
    let (x, y) = (frame.width / 2.0, frame.height / 2.0);
    let point = |dx: f64, dy: f64| format!("{} {}", fmt_num(x + dx * size), fmt_num(y + dy * size));
    let content = if is_radio {
        // A line without length and with round ends is a dot.
        format!("q 1 J {} w {} m {} l S Q\n", fmt_num(size), point(0.0, 0.0), point(0.001, 0.0))
    } else {
        let line = fmt_num(size * 0.22);
        format!("q 1 J 1 j {line} w {} m {} l {} l S Q\n", point(-0.6, 0.0), point(-0.15, -0.5), point(0.65, 0.55))
    };
    frame.content += &content;
    Some(frame.store(pdf, Dictionary::new()))
}

/// The letters of a field.
enum Letters {
    /// From the font that the form wants.
    Own(Box<Font>, Object),
    /// That font does not have all of them.
    System(fontdb::ID),
}

/// Draws the text of a field.
struct Writer<'a> {
    pdf: &'a mut Pdf,
    frame: Frame,
    letters: Letters,
    font_name: String,
    /// 0 if it depends on the space.
    size: f64,
    /// Operators that set the color.
    color: String,
    /// 0 left, 1 in the middle, 2 right.
    align: i64,
    flags: i64,
}

impl<'a> Writer<'a> {
    /// `text` is all that will be written.
    fn new(pdf: &'a mut Pdf, std: &StdWidths, place: ObjectId, text: &str) -> Result<Writer<'a>> {
        let dict = dict_of(pdf, place).cloned().context("This field is damaged")?;
        let frame = Frame::new(pdf, &dict).context("This field is damaged")?;
        let look = default_of(pdf, &dict, b"DA").and_then(|o| o.as_str().ok()).unwrap_or(b"/Helv 0 Tf 0 g").to_vec();
        let (mut font_name, mut size, mut color) = ("Helv".to_string(), 0.0, String::new());
        for op in parse(&look) {
            match &op.name[..] {
                b"Tf" => {
                    font_name = op.name_arg().map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or(font_name);
                    size = op.args.iter().filter_map(Token::num).next_back().unwrap_or(0.0).abs();
                }
                b"g" | b"rg" | b"k" => color = String::from_utf8_lossy(&look[op.range.clone()]).into_owned(),
                _ => {}
            }
        }
        let resources = form(pdf).and_then(|f| pdf.doc.look(f, b"DR")).and_then(|r| pdf.doc.dict(r));
        let fonts = resources.and_then(|r| pdf.doc.look(r, b"Font")).and_then(|f| pdf.doc.dict(f));
        let object = fonts.and_then(|f| f.get(font_name.as_bytes()).ok()).cloned();
        let own = object.as_ref().and_then(|o| pdf.doc.dict(o)).map(|d| Font::load(&pdf.doc, d, std));
        let (align, flags) = (whole(default_of(pdf, &dict, b"Q")), whole(inherited(pdf, &dict, b"Ff")));
        let needed: String = text.chars().filter(|c| !c.is_control()).collect();
        let letters = match (own, object) {
            (Some(font), Some(object)) if font.supported && needed.chars().all(|c| font.encode(c).is_some()) => {
                Letters::Own(Box::new(font), object)
            }
            (own, _) => {
                let (name, style) = own.map_or(("Helvetica".into(), crate::font::Style::default()), |f| (f.name, f.style));
                // The asterisk stands for the letters of a password.
                let face = pdf.fonts.find(&name, style, &format!("{needed}*"));
                Letters::System(face.context("No font on this computer has all of these letters")?)
            }
        };
        Ok(Writer { pdf, frame, letters, font_name, size, color, align, flags })
    }

    /// Letters as they are written in the file, and how wide they are for size 1.
    fn encoded(&mut self, text: &str) -> Vec<(String, f64)> {
        let letter = |c: char| match &self.letters {
            Letters::Own(font, _) => {
                let code = font.encode(c)?;
                Some((format!("{:0width$X}", code.code, width = 2 * code.len as usize), font.width(code) / 1000.0))
            }
            Letters::System(face) => self.pdf.fonts.use_char(*face, c).map(|(glyph, width)| (format!("{glyph:04X}"), width / 1000.0)),
        };
        text.chars().filter_map(letter).collect()
    }

    fn width(&mut self, text: &str) -> f64 {
        self.encoded(text).iter().map(|(_, w)| w).sum()
    }

    fn padding(&self) -> f64 {
        (2.0 * self.frame.border).max(2.0)
    }

    /// One line of text. `at` is where the baseline starts.
    fn put(&mut self, out: &mut String, text: &str, at: (f64, f64)) {
        let codes: String = self.encoded(text).into_iter().map(|(code, _)| code).collect();
        if !codes.is_empty() {
            let _ = writeln!(out, "1 0 0 1 {} {} Tm <{codes}> Tj", fmt_num(at.0), fmt_num(at.1));
        }
    }

    /// Where a line of this width begins.
    fn start(&self, width: f64) -> f64 {
        let (padding, free) = (self.padding(), self.frame.width - width);
        match self.align {
            1 => free / 2.0,
            2 => free - padding,
            _ => padding,
        }
    }

    fn draw(mut self, field: &Field, text: &str) -> Result<ObjectId> {
        let mut out = String::new();
        let mut behind = String::new();
        let size = match &field.kind {
            Kind::Choice { options, .. } if self.flags & COMBO == 0 => self.list(&mut out, &mut behind, options, text),
            Kind::Text { max_len: Some(cells), .. } if self.flags & COMB != 0 => self.cells(&mut out, text, *cells),
            Kind::Text { is_multiline: true, .. } => self.paragraph(&mut out, text),
            Kind::Text { is_password: true, .. } => self.line(&mut out, &"*".repeat(text.chars().count())),
            _ => self.line(&mut out, text),
        };
        let font = match &self.letters {
            Letters::Own(_, object) => object.clone(),
            // Nothing was written with it if there is no text.
            Letters::System(_) if out.is_empty() => Object::Null,
            Letters::System(face) => self.pdf.embed_font(*face).context("The font could not be embedded")?.into(),
        };
        // Its own name: the usual one belongs to the font of the form.
        let font_name = if matches!(self.letters, Letters::Own(..)) { self.font_name.clone() } else { "EdF0".into() };
        let edge = self.frame.border;
        let clip = format!(
            "{0} {0} {1} {2} re W n",
            fmt_num(edge),
            fmt_num((self.frame.width - 2.0 * edge).max(0.0)),
            fmt_num((self.frame.height - 2.0 * edge).max(0.0))
        );
        self.frame.content += &format!("/Tx BMC\nq\n{clip}\n{behind}");
        let mut fonts = Dictionary::new();
        if !out.is_empty() {
            let color = &self.color;
            self.frame.content += &format!("BT\n{color}\n/{font_name} {} Tf\n{out}ET\n", fmt_num(size));
            fonts.set(font_name, font);
        }
        self.frame.content += "Q\nEMC\n";
        Ok(self.frame.store(self.pdf, dictionary! { "Font" => fonts }))
    }

    /// The size of the letters if a line has to fit.
    fn fitting(&self, width: f64, height: f64) -> f64 {
        if self.size > 0.0 {
            return self.size;
        }
        let inside = self.frame.width - 2.0 * self.padding();
        (height / LEADING).min(inside / width.max(1e-6)).max(SMALLEST)
    }

    /// The baseline of a line in the middle, by the height of the capital letters.
    fn middle(&self, size: f64) -> f64 {
        self.frame.height / 2.0 - 0.35 * size
    }

    fn line(&mut self, out: &mut String, text: &str) -> f64 {
        let text = text.replace('\n', " ");
        let width = self.width(&text);
        let size = self.fitting(width, self.frame.height - 2.0 * self.frame.border);
        let at = (self.start(width * size), self.middle(size));
        self.put(out, &text, at);
        size
    }

    /// Every letter in a cell of its own.
    fn cells(&mut self, out: &mut String, text: &str, count: usize) -> f64 {
        let cell = self.frame.width / count as f64;
        let widest = text.chars().map(|c| self.width(&c.to_string())).fold(0.1, f64::max);
        let size = if self.size > 0.0 { self.size } else { (self.frame.height / LEADING).min(cell / widest).max(SMALLEST) };
        for (i, c) in text.chars().take(count).enumerate() {
            let letter = c.to_string();
            let x = (i as f64 + 0.5) * cell - self.width(&letter) * size / 2.0;
            let y = self.middle(size);
            self.put(out, &letter, (x, y));
        }
        size
    }

    fn paragraph(&mut self, out: &mut String, text: &str) -> f64 {
        let (padding, height) = (self.padding(), self.frame.height);
        let inside = self.frame.width - 2.0 * padding;
        let mut size = if self.size > 0.0 { self.size } else { USUAL };
        let mut lines = self.wrapped(text, inside / size);
        while self.size == 0.0 && size > SMALLEST && lines.len() as f64 * size * LEADING > height - 2.0 * padding {
            size -= 0.5;
            lines = self.wrapped(text, inside / size);
        }
        for (i, line) in lines.iter().enumerate() {
            let width = self.width(line);
            let x = self.start(width * size);
            self.put(out, line, (x, height - padding - (0.9 + i as f64 * LEADING) * size));
        }
        size
    }

    /// Lines that are not wider than `width`, for size 1.
    fn wrapped(&mut self, text: &str, width: f64) -> Vec<String> {
        let mut out = vec![];
        for paragraph in text.split('\n') {
            let mut line = String::new();
            for word in paragraph.split_inclusive(' ') {
                if !line.is_empty() && self.width(&line) + self.width(word.trim_end()) > width {
                    out.push(std::mem::take(&mut line));
                }
                for c in word.chars() {
                    // A word that is longer than a line.
                    if c != ' ' && !line.is_empty() && !line.ends_with(' ') && self.width(&line) + self.width(&c.to_string()) > width {
                        out.push(std::mem::take(&mut line));
                    }
                    line.push(c);
                }
            }
            out.push(line);
        }
        out
    }

    /// The options below each other, with the chosen one on a background.
    fn list(&mut self, out: &mut String, behind: &mut String, options: &[(String, String)], chosen: &str) -> f64 {
        let size = if self.size > 0.0 { self.size } else { USUAL };
        let (row, padding, height) = (size * LEADING, self.frame.border + 1.0, self.frame.height);
        let rows = (((height - 2.0 * padding) / row) as usize).max(1);
        let at = options.iter().position(|(shown, _)| shown == chosen);
        let first = at.map_or(0, |i| (i + 1).saturating_sub(rows));
        for (i, (shown, _)) in options.iter().enumerate().skip(first).take(rows + 1) {
            let top = height - padding - (i - first) as f64 * row;
            if at == Some(i) {
                let (y, width) = (fmt_num(top - row), fmt_num(self.frame.width));
                let _ = writeln!(behind, "q 0.6 0.76 0.85 rg 0 {y} {width} {} re f Q", fmt_num(row));
            }
            self.put(out, shown, (self.padding(), top - 0.9 * size));
        }
        size
    }
}
