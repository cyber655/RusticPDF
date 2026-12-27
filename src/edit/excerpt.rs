//! Text, pictures and shapes that are copied to another place, also in another
//! file, and look the same there: the very same letters are drawn again, with the
//! fonts they had.

use super::{
    Category, Content, NewResource, PageEdit, append, assemble, free_name, from_view, items_in, put_matrix, put_name,
};
use crate::document::{Parcel, Pdf, Resolve};
use crate::geom::{Affine, Point};
use crate::group::{Group, picture_area};
use crate::lexer::{Token, parse};
use crate::scene::{Bounds, Scene, Selection};
use anyhow::{Result, ensure};
use lopdf::{Dictionary, Object, ObjectId, Stream, dictionary};
use std::collections::HashSet;
use std::ops::Range;

/// Letters reach beyond the height their font claims, in parts of the size.
const OVERHANG: f64 = 0.5;

/// Taken from a page. It stays as it was, whatever happens to its file.
pub struct Excerpt {
    /// Draws everything where it was on its page.
    form: Parcel,
    /// That page → points of the page as displayed.
    to_view: Affine,
    /// Where that was, as displayed: from the top left, y down.
    area: Bounds,
    /// The height of its first line. 0 if there is not only text.
    first_line: f64,
    is_white: bool,
    has_only_text: bool,
    is_group: bool,
}

impl Excerpt {
    /// Take ranges of units in some lines, from top to bottom. No line is in there twice.
    pub fn new(pdf: &Pdf, scene: &Scene, parts: &[(usize, Range<usize>)]) -> Result<Excerpt> {
        let text = Group { text: parts.to_vec(), ..Group::default() };
        Ok(Excerpt { is_group: false, ..Excerpt::of(pdf, scene, &text)? })
    }

    /// Take everything in a group.
    pub fn of(pdf: &Pdf, scene: &Scene, group: &Group) -> Result<Excerpt> {
        let to_view = scene.page_box.to_view();
        let (mut on_page, mut area) = (Bounds::EMPTY, Bounds::EMPTY);
        let has_only_text = group.has_only_text();
        // A line has a thickness on both sides.
        let (mut first_line, mut overhang) = (0.0, group.thickness(scene));
        let mut is_white = has_only_text;
        for (nth, (line, units)) in group.text.iter().enumerate() {
            let quad = scene.quad(&Selection::Text { line: *line, units: units.clone() });
            on_page.add(&quad);
            area.add(&quad.map(|p| to_view.apply(p)));
            if nth == 0 && has_only_text {
                first_line = area.y1 - area.y0;
            }
            let line = &scene.lines[*line];
            overhang = overhang.max(OVERHANG * line.size);
            let mut runs = line.runs.iter().enumerate().filter(|(ri, _)| items_in(line, *ri, units).is_some());
            is_white &= runs.all(|(_, run)| scene.runs[*run].color.is_some_and(|c| c.iter().all(|v| *v > 0.9)));
        }
        let pictures = group.pictures.iter().map(|i| picture_area(scene, *i));
        for place in pictures.chain(group.drawings.iter().map(|i| scene.drawings[*i].area)) {
            on_page.add(&place.corners());
            area.add(&place.corners().map(|p| to_view.apply(p)));
        }

        // Written like what goes to the next page, but into a copy of this one.
        let mut edit = PageEdit::of_group(scene, group, Affine::IDENTITY, 1);
        ensure!(!edit.runs.is_empty() || !edit.others.is_empty(), "There is nothing here");
        if let Some((first, _)) = group.text.first() {
            // There is nothing above the first line any more.
            let own = edit.runs.iter_mut().filter(|(run, _)| scene.lines[*first].runs.contains(run));
            own.flat_map(|(_, parts)| parts).for_each(|p| (p.breaks, p.continues_word) = (Some(0), Some(false)));
        }
        let mut page = pdf.page_alone(scene.page)?;
        let edits = edit.streams(&page, scene, 1)?;
        let (data, resources) = assemble(&mut page, scene, edits, Content::OnlyEdits)?;
        let (data, resources) = tidied(&mut page, &data, &resources);
        let b = &on_page;
        let sides = [b.x0 - overhang, b.y0 - overhang, b.x1 + overhang, b.y1 + overhang];
        let dict = dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "Resources" => resources,
            "BBox" => sides.map(Object::Real).to_vec(),
        };
        let mut form = Stream::new(dict, data);
        let _ = form.compress();
        let form = page.add(form);
        let form = page.take_out(form);
        Ok(Excerpt { form, to_view, area, first_line, is_white, has_only_text, is_group: true })
    }

    /// Width and height as displayed.
    pub fn size(&self) -> (f64, f64) {
        (self.area.x1 - self.area.x0, self.area.y1 - self.area.y0)
    }

    pub fn first_line(&self) -> f64 {
        self.first_line
    }

    /// Whether nobody can see it on white paper.
    pub fn is_white(&self) -> bool {
        self.is_white
    }

    /// Whether there are neither pictures nor shapes in it.
    pub fn has_only_text(&self) -> bool {
        self.has_only_text
    }

    /// Whether it is everything in an area, which can be several texts.
    pub fn is_group(&self) -> bool {
        self.is_group
    }

    /// Put it on top of a page. `at` is its top left corner as displayed.
    pub fn put(&self, pdf: &mut Pdf, scene: &Scene, at: Point) -> Result<()> {
        // As a form, because the names of its fonts can be those of others here. It
        // also stays a text of its own next to what is there.
        let form = pdf.put_in(&self.form);
        let name = free_name(pdf, &scene.streams[0].resources, Category::XObject, "EdX", form, 0);
        let there = Affine::translate(at.0 - self.area.x0, at.1 - self.area.y0);
        let mut out = vec![];
        put_matrix(&mut out, &self.to_view.then(&there).then(&from_view(scene)?), "cm");
        put_name(&mut out, &name);
        out.extend_from_slice(b"Do\n");
        append(pdf, scene, out, vec![NewResource { category: Category::XObject, name, object: form }])
    }
}

type Names = &'static [&'static [u8]];

/// Operators that set the same thing: those that replace all of it, and the rest.
const KINDS: [(Names, Names); 3] = [
    (&[b"Tf"], &[]),
    (&[b"g", b"rg", b"k", b"cs"], &[b"sc", b"scn"]),
    (&[b"G", b"RG", b"K", b"CS"], &[b"SC", b"SCN"]),
];
/// Operators that draw nothing, so they do not need any of that.
const NEUTRAL: [&[u8]; 19] = [
    b"cm", b"gs", b"w", b"J", b"j", b"M", b"d", b"ri", b"i", b"BT", b"ET", b"Tm", b"Tc", b"Tw", b"Tz", b"TL", b"Tr",
    b"Ts", b"MP",
];
/// Operators for shapes, which need colors but no font.
const SHAPES: [&[u8]; 21] = [
    b"m", b"l", b"c", b"v", b"y", b"h", b"re", b"W", b"W*", b"n", b"f", b"F", b"f*", b"S", b"s", b"B", b"B*", b"b", b"b*",
    b"sh", b"BI",
];

/// Leave out fonts and colors that are never used. Each piece of text brings along
/// everything that was set in front of it on its page.
fn without_unused(content: &[u8]) -> Vec<u8> {
    let ops = parse(content);
    // From the end: whether each kind is set again before anything is drawn.
    let mut is_replaced = [true; KINDS.len()];
    let mut behind = vec![];
    let mut kept = vec![];
    for op in ops.iter().rev() {
        let name = &op.name[..];
        let kind = KINDS.iter().position(|(whole, rest)| whole.contains(&name) || rest.contains(&name));
        match (name, kind) {
            (_, Some(k)) if is_replaced[k] => continue,
            (_, Some(k)) => is_replaced[k] = KINDS[k].0.contains(&name),
            (b"Q", _) => behind.push(std::mem::replace(&mut is_replaced, [true; KINDS.len()])),
            (b"q", _) => {
                let after = behind.pop().unwrap_or([true; KINDS.len()]);
                is_replaced = std::array::from_fn(|k| is_replaced[k] && after[k]);
            }
            _ if NEUTRAL.contains(&name) => {}
            _ if SHAPES.contains(&name) => is_replaced = [is_replaced[0], false, false],
            _ => is_replaced = [false; KINDS.len()],
        }
        kept.push(op);
    }
    kept.iter().rev().flat_map(|op| [&content[op.range.clone()], &b"\n"[..]].concat()).collect()
}

/// Content and resources without what is not needed, so that nothing else of the
/// page gets into another file. The same goes for the forms in there, which must
/// not be shown anywhere else.
fn tidied(pdf: &mut Pdf, content: &[u8], resources: &Dictionary) -> (Vec<u8>, Dictionary) {
    let content = without_unused(content);
    let ops = parse(&content);
    let names = ops.iter().flat_map(|op| &op.args).filter_map(|t| if let Token::Name(n) = t { Some(&n[..]) } else { None });
    let names: HashSet<&[u8]> = names.collect();
    let mut needed = Dictionary::new();
    for (category, all) in resources {
        // An old list of what is used has no names.
        let Some(all) = pdf.doc.dict(all) else { continue };
        let used = all.iter().filter(|(name, _)| names.contains(&name[..])).map(|(name, o)| (name.clone(), o.clone()));
        let used: Dictionary = used.collect();
        if !used.is_empty() {
            needed.set(category.clone(), used);
        }
    }
    let forms = pdf.doc.look(&needed, b"XObject").and_then(|o| pdf.doc.dict(o));
    let forms: Vec<ObjectId> = forms.into_iter().flatten().filter_map(|(_, o)| o.as_reference().ok()).collect();
    for id in forms {
        let Some(Object::Stream(form)) = pdf.doc.objects.get(&id).cloned() else { continue };
        let own = pdf.doc.look(&form.dict, b"Resources").and_then(|o| pdf.doc.dict(o)).cloned();
        let (Some(own), Some(drawn)) = (own, pdf.doc.stream_data(&id.into())) else { continue };
        let (drawn, own) = tidied(pdf, &drawn, &own);
        let mut dict = form.dict;
        for key in [&b"Filter"[..], b"DecodeParms", b"Length"] {
            dict.remove(key);
        }
        dict.set("Resources", own);
        let mut form = Stream::new(dict, drawn);
        let _ = form.compress();
        pdf.set(id, form);
    }
    (content, needed)
}

/// The lines of the text that was put on a page last, from top to bottom. There
/// were `before` runs without it.
pub fn new_lines(scene: &Scene, before: usize) -> Vec<usize> {
    let is_new = |line: &usize| scene.lines[*line].runs.iter().all(|r| *r >= before);
    let mut lines: Vec<usize> = (0..scene.lines.len()).filter(is_new).collect();
    let first = lines.first().and_then(|l| scene.lines[*l].frame.invert());
    if let Some(inverse) = first {
        let height = |line: &usize| {
            let frame = &scene.lines[*line].frame;
            inverse.apply((frame.e, frame.f)).1
        };
        lines.sort_by(|a, b| height(b).total_cmp(&height(a)));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::without_unused;

    #[test]
    fn only_fonts_and_colors_that_are_used_are_kept() {
        let content = b"q\n/F1 9 Tf\n/C cs\n0.5 sc\n1 0 0 rg\n/F2 12 Tf\n2 Tc\nBT\n<41> Tj\n0 g\nET\nQ\n";
        let kept = "q\n1 0 0 rg\n/F2 12 Tf\n2 Tc\nBT\n<41> Tj\nET\nQ\n";
        assert_eq!(String::from_utf8(without_unused(content)).unwrap(), kept);
        // Behind the inner level, the font from in front of it is in effect again.
        let nested = "/F1 9 Tf\nq\n/F2 9 Tf\n<41> Tj\nQ\n<41> Tj\n";
        assert_eq!(String::from_utf8(without_unused(nested.as_bytes())).unwrap(), nested);
        // The color needs its color space.
        let color = "/C cs\n0.5 sc\n<41> Tj\n";
        assert_eq!(String::from_utf8(without_unused(color.as_bytes())).unwrap(), color);
        // A shape has colors, but no font.
        let shape = b"/F1 9 Tf\n1 0 0 rg\n0 0 9 9 re\nf\n";
        assert_eq!(String::from_utf8(without_unused(shape)).unwrap(), "1 0 0 rg\n0 0 9 9 re\nf\n");
    }
}
