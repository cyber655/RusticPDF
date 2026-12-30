//! Links on a page: where they are, where they lead, and how to add, change and
//! remove them. Each one is known by its place in the list of the page.

use crate::addresses;
use crate::document::{Pdf, Resolve, name_of, num_of};
use crate::form::{self, rect};
use crate::geom::{Point, Quad, quad_center, quad_of};
use crate::scene::{Bounds, Line, Scene};
use lopdf::{Dictionary, Object, ObjectId, dictionary};
use std::ops::Range;

/// Lists of names are divided into parts. Damaged files may even do so in circles.
const MAX_PARTS: usize = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// For the browser or the mail program.
    Address(String),
    /// A page of the same file, and how far down on it, in points as displayed.
    Page { page: ObjectId, down: f64 },
}

/// A link that leads to something to open.
pub struct Link {
    /// In page space, see `areas`.
    pub areas: Vec<Bounds>,
    pub target: Target,
}

impl Link {
    pub fn is_at(&self, point: Point) -> bool {
        self.areas.iter().any(|a| holds(a, point))
    }
}

/// All links on a page that lead to something to open, and all addresses that are only
/// written there.
pub fn all(pdf: &Pdf, scene: &Scene) -> Vec<Link> {
    let read = |link| Some(Link { areas: areas(pdf, link), target: leads_to(pdf, link)? });
    let known = links(pdf, scene.page).filter_map(|(_, link)| read(link));
    let mut all: Vec<Link> = known.filter(|link| !link.areas.is_empty()).collect();
    // Most of the written ones are a link anyway.
    let is_new = |new: &Link| !all.iter().any(|l| l.is_at(quad_center(&new.areas[0].corners())));
    let written: Vec<Link> = lines(scene).flat_map(written_in).filter(is_new).collect();
    all.extend(written);
    all
}

/// Where the address leads that is written at a point in page space.
pub fn written_at(scene: &Scene, point: Point) -> Option<Target> {
    let is_here = |line: &&Line| !line.units.is_empty() && holds(&around(&line.quad()), point);
    lines(scene).filter(is_here).flat_map(written_in).find(|link| link.is_at(point)).map(|link| link.target)
}

fn lines(scene: &Scene) -> impl Iterator<Item = &Line> {
    scene.lines.iter().chain(&scene.scanned_lines)
}

/// The addresses in a line of text.
fn written_in(line: &Line) -> Vec<Link> {
    let text: String = line.units.iter().map(|u| &u.text[..]).collect();
    let mut end = 0;
    let place = |text: &str| {
        end += text.len();
        end - text.len()..end
    };
    let places: Vec<Range<usize>> = line.units.iter().map(|u| &u.text[..]).map(place).collect();
    let link = |(part, address): (Range<usize>, String)| {
        let is_in = |place: &Range<usize>| place.start < part.end && part.start < place.end;
        let (first, last) = (places.iter().position(is_in)?, places.iter().rposition(is_in)?);
        let (x0, x1) = line.extent(&(first..last + 1));
        let quad = quad_of(&line.frame, x0, line.descent * line.size, x1, line.ascent * line.size);
        Some(Link { areas: vec![around(&quad)], target: Target::Address(address) })
    };
    addresses::find_all(&text).into_iter().filter_map(link).collect()
}

/// Where the link at a point in page space leads. The last one is on top.
pub fn at(pdf: &Pdf, page: ObjectId, point: Point) -> Option<Target> {
    target(pdf, page, find(pdf, page, point)?)
}

/// The link at a point in page space.
pub fn find(pdf: &Pdf, page: ObjectId, point: Point) -> Option<usize> {
    links(pdf, page).rev().find(|(_, link)| areas(pdf, link).iter().any(|a| holds(a, point))).map(|(i, _)| i)
}

fn holds(area: &Bounds, (x, y): Point) -> bool {
    (area.x0..=area.x1).contains(&x) && (area.y0..=area.y1).contains(&y)
}

/// The link that most of these outlines are in already.
pub fn covering(pdf: &Pdf, page: ObjectId, quads: &[Quad]) -> Option<usize> {
    let size = |b: &Bounds| (b.x1 - b.x0).max(0.0) * (b.y1 - b.y0).max(0.0);
    let parts: Vec<Bounds> = quads.iter().map(|q| around(q)).collect();
    let whole: f64 = parts.iter().map(size).sum();
    let is_covered = |link: &Dictionary| {
        let areas = areas(pdf, link);
        let covered = |part: &Bounds| areas.iter().map(|a| size(&part.intersect(a))).sum::<f64>();
        parts.iter().map(covered).sum::<f64>() > whole / 2.0
    };
    links(pdf, page).rev().find(|&(_, link)| is_covered(link)).map(|(i, _)| i)
}

/// The areas of all links on a page, in page space.
pub fn places(pdf: &Pdf, page: ObjectId) -> Vec<Bounds> {
    links(pdf, page).flat_map(|(_, link)| areas(pdf, link)).collect()
}

/// All links with their places in the list.
fn links(pdf: &Pdf, page: ObjectId) -> impl DoubleEndedIterator<Item = (usize, &Dictionary)> {
    let all = pdf.doc.look(pdf.page_dict(page), b"Annots").and_then(|o| o.as_array().ok());
    let all = all.map(Vec::as_slice).unwrap_or_default();
    all.iter().enumerate().filter_map(move |(i, o)| {
        let link = pdf.doc.dict(o)?;
        (name_of(pdf.doc.look(link, b"Subtype")).as_deref() == Some("Link")).then_some((i, link))
    })
}

/// A link can consist of several parts, such as one for each line of a text.
fn areas(pdf: &Pdf, link: &Dictionary) -> Vec<Bounds> {
    let Some(whole) = rect(pdf, link) else { return vec![] };
    let Some(Object::Array(corners)) = pdf.doc.look(link, b"QuadPoints") else { return vec![whole] };
    let corners: Vec<f64> = corners.iter().filter_map(|o| num_of(Some(pdf.doc.deref(o)))).collect();
    let part = |c: &[f64; 8]| around(&[(c[0], c[1]), (c[2], c[3]), (c[4], c[5]), (c[6], c[7])]);
    let parts: Vec<Bounds> = corners.as_chunks::<8>().0.iter().map(part).collect();
    // Parts that go beyond the area do not count.
    let fits = |p: &Bounds| p.x0 > whole.x0 - 1.0 && p.y0 > whole.y0 - 1.0 && p.x1 < whole.x1 + 1.0 && p.y1 < whole.y1 + 1.0;
    if !parts.is_empty() && parts.iter().all(fits) { parts } else { vec![whole] }
}

fn around(points: &[Point]) -> Bounds {
    let mut area = Bounds::EMPTY;
    area.add(points);
    area
}

/// Where a link leads. `None` if that is nothing to open, see `address`.
pub fn target(pdf: &Pdf, page: ObjectId, link: usize) -> Option<Target> {
    links(pdf, page).find(|(i, _)| *i == link).and_then(|(_, link)| leads_to(pdf, link))
}

fn leads_to(pdf: &Pdf, link: &Dictionary) -> Option<Target> {
    if let Some(place) = pdf.doc.look(link, b"Dest") {
        return page_at(pdf, place);
    }
    let action = pdf.doc.dict(pdf.doc.look(link, b"A")?)?;
    match &name_of(pdf.doc.look(action, b"S"))?[..] {
        "URI" => address(pdf.doc.look(action, b"URI")?.as_str().ok()?).map(Target::Address),
        "GoTo" => page_at(pdf, pdf.doc.look(action, b"D")?),
        // Scripts, programs and other files.
        _ => None,
    }
}

/// Put a link on top of a page. There is one outline for each part of it, in page space.
pub fn add(pdf: &mut Pdf, page: ObjectId, quads: &[Quad], target: &Target) {
    let quads: Vec<Quad> = quads.iter().map(|q| q.map(|(x, y)| (rounded(x), rounded(y)))).collect();
    let area = around(quads.as_flattened());
    let mut link = dictionary! {
        "Type" => "Annot", "Subtype" => "Link", "P" => page,
        "Rect" => [area.x0, area.y0, area.x1, area.y1].map(Object::Real).to_vec(),
        // Without this, other programs draw a black frame.
        "Border" => [0.0; 3].map(Object::Real).to_vec(),
        // It belongs to the page when that is printed, too.
        "F" => 4,
    };
    if quads.len() > 1 {
        // The upper corners come first, as in the files of Acrobat.
        let corners = quads.iter().flat_map(|[a, b, c, d]| [d, c, a, b]);
        let numbers: Vec<Object> = corners.flat_map(|(x, y)| [Object::Real(*x), Object::Real(*y)]).collect();
        link.set("QuadPoints", numbers);
    }
    lead_to(pdf, &mut link, target);
    let link = pdf.add(link);
    let mut all = annotations(pdf, page);
    all.push(link.into());
    set_annotations(pdf, page, all);
}

/// Let a link lead somewhere else.
pub fn change(pdf: &mut Pdf, page: ObjectId, link: usize, target: &Target) {
    let mut all = annotations(pdf, page);
    let Some(entry) = all.get_mut(link) else { return };
    let Some(mut changed) = pdf.doc.dict(entry).cloned() else { return };
    lead_to(pdf, &mut changed, target);
    if let Ok(id) = entry.as_reference() {
        pdf.set(id, changed);
    } else {
        *entry = changed.into();
    }
    set_annotations(pdf, page, all);
}

/// Take a link off a page. What is below it stays.
pub fn remove(pdf: &mut Pdf, page: ObjectId, link: usize) {
    let mut all = annotations(pdf, page);
    if link >= all.len() {
        return;
    }
    let gone = all.remove(link);
    set_annotations(pdf, page, all);
    if let Ok(id) = gone.as_reference() {
        form::remove(pdf, id);
    }
}

fn annotations(pdf: &Pdf, page: ObjectId) -> Vec<Object> {
    let all = pdf.doc.look(pdf.page_dict(page), b"Annots").and_then(|o| o.as_array().ok());
    all.cloned().unwrap_or_default()
}

fn set_annotations(pdf: &mut Pdf, page: ObjectId, all: Vec<Object>) {
    let mut dict = pdf.page_dict(page).clone();
    if all.is_empty() {
        dict.remove(b"Annots");
    } else {
        dict.set("Annots", all);
    }
    pdf.set(page, dict);
    pdf.touch(page);
}

fn lead_to(pdf: &Pdf, link: &mut Dictionary, target: &Target) {
    for old in [&b"A"[..], b"Dest", b"PA"] {
        link.remove(old);
    }
    match target {
        Target::Address(address) => {
            let address = Object::string_literal(in_ascii(address));
            link.set("A", dictionary! { "S" => "URI", "URI" => address });
        }
        Target::Page { page, down } => {
            let to_page = pdf.page_box(*page).to_view().invert();
            let (x, y) = to_page.map(|m| m.apply((0.0, *down))).unwrap_or_default();
            // Without a number at the end, the zoom stays as it is.
            let place: Vec<Object> =
                vec![(*page).into(), "XYZ".into(), rounded(x).into(), rounded(y).into(), Object::Null];
            link.set("Dest", place);
        }
    }
}

/// More digits would only make the file larger.
fn rounded(number: f64) -> f64 {
    (number * 1000.0).round() / 1000.0
}

/// A PDF cannot have other letters in an address.
fn in_ascii(address: &str) -> String {
    let letter = |b: u8| if b.is_ascii_graphic() { char::from(b).to_string() } else { format!("%{b:02X}") };
    address.bytes().map(letter).collect()
}

/// The address that somebody means who types this. Its start can be missing.
pub fn read_address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let (kind, rest) = typed.split_once(':').unwrap_or_default();
    // What is before a port, as in "example.com:8080", is no kind of address.
    if !kind.is_empty() && !kind.contains(['.', '/', '@', '?']) {
        return address(typed.as_bytes()).filter(|_| !rest.trim_matches('/').is_empty());
    }
    let has_name = typed.starts_with(char::is_alphanumeric) && typed.trim_matches('.').contains('.');
    if !has_name || typed.contains(char::is_whitespace) {
        return None;
    }
    let is_mail = typed.contains('@') && !typed.contains('/');
    Some(if is_mail { format!("mailto:{typed}") } else { format!("https://{typed}") })
}

/// Only what is for a browser or a mail program: any other address could start
/// something else on this computer.
fn address(bytes: &[u8]) -> Option<String> {
    let text: String = String::from_utf8_lossy(bytes).chars().filter(|c| !c.is_control()).collect();
    let text = text.trim();
    let kind = text.split_once(':').map(|(kind, _)| kind.to_ascii_lowercase());
    match kind.as_deref() {
        Some("http" | "https" | "mailto") => Some(text.into()),
        _ if text.starts_with("www.") => Some(format!("https://{text}")),
        _ => None,
    }
}

/// The place can also be a name that the file explains elsewhere.
fn page_at(pdf: &Pdf, place: &Object) -> Option<Target> {
    let place = match place {
        Object::Name(name) | Object::String(name, _) => named(pdf, name)?,
        place => place,
    };
    let place = match place {
        Object::Dictionary(d) => pdf.doc.look(d, b"D")?,
        place => place,
    };
    let Object::Array(parts) = place else { return None };
    let page = match parts.first()? {
        Object::Reference(id) => *id,
        // Some programs write its index instead.
        index => *pdf.pages().get(num_of(Some(index))? as usize)?,
    };
    if !pdf.pages().contains(&page) {
        return None;
    }
    let number = |i: usize| num_of(parts.get(i).map(|o| pdf.doc.deref(o)));
    let (left, top) = match name_of(parts.get(1)).as_deref() {
        Some("XYZ") => (number(2), number(3)),
        Some("FitH" | "FitBH") => (None, number(2)),
        Some("FitR") => (number(2), number(5)),
        _ => (None, None),
    };
    let area = pdf.page_box(page);
    let down = match (left, top) {
        (None, None) => 0.0,
        _ => area.to_view().apply((left.unwrap_or(area.x0), top.unwrap_or(area.y1))).1.clamp(0.0, area.size().1),
    };
    Some(Target::Page { page, down })
}

/// The place with this name. Old files have a single list of them.
fn named<'a>(pdf: &'a Pdf, name: &[u8]) -> Option<&'a Object> {
    let catalog = pdf.doc.catalog().ok()?;
    let old = pdf.doc.look(catalog, b"Dests").and_then(|o| pdf.doc.dict(o));
    if let Some(place) = old.and_then(|all| pdf.doc.look(all, name)) {
        return Some(place);
    }
    let names = pdf.doc.dict(pdf.doc.look(catalog, b"Names")?)?;
    let mut rest = vec![pdf.doc.look(names, b"Dests")?];
    for _ in 0..MAX_PARTS {
        let Some(part) = pdf.doc.dict(rest.pop()?).filter(|part| may_have(pdf, part, name)) else { continue };
        if let Some(Object::Array(all)) = pdf.doc.look(part, b"Names") {
            let is_it = |pair: &&[Object]| pdf.doc.deref(&pair[0]).as_str().is_ok_and(|n| n == name);
            if let Some([_, place]) = all.chunks(2).find(is_it) {
                return Some(pdf.doc.deref(place));
            }
        }
        if let Some(Object::Array(parts)) = pdf.doc.look(part, b"Kids") {
            rest.extend(parts);
        }
    }
    None
}

/// Whether a name can be in a part of the list, which tells its first and last one.
fn may_have(pdf: &Pdf, part: &Dictionary, name: &[u8]) -> bool {
    let Some(Object::Array(ends)) = pdf.doc.look(part, b"Limits") else { return true };
    let ends: Vec<&[u8]> = ends.iter().filter_map(|o| pdf.doc.deref(o).as_str().ok()).collect();
    !matches!(ends[..], [first, last] if name < first || name > last)
}

#[cfg(test)]
mod tests {
    use super::{address, read_address};

    #[test]
    fn only_addresses_for_a_browser_or_mail_program_are_opened() {
        assert_eq!(address(b" https://example.com/a?b=c ").as_deref(), Some("https://example.com/a?b=c"));
        assert_eq!(address(b"MAILTO:jane@example.com").as_deref(), Some("MAILTO:jane@example.com"));
        assert_eq!(address(b"www.example.com").as_deref(), Some("https://www.example.com"));
        for other in ["file:///Applications/Calculator.app", "javascript:alert(1)", "ssh://example.com", "readme.txt", ""] {
            assert_eq!(address(other.as_bytes()), None, "{other}");
        }
    }

    #[test]
    fn the_start_of_a_typed_address_can_be_missing() {
        for (typed, meant) in [
            (" example.com ", "https://example.com"),
            ("www.example.com/a?b=c:d", "https://www.example.com/a?b=c:d"),
            ("example.com:8080/a", "https://example.com:8080/a"),
            ("example.com/@jane", "https://example.com/@jane"),
            ("http://localhost:3000", "http://localhost:3000"),
            ("jane@example.com", "mailto:jane@example.com"),
            ("mailto:jane@example.com", "mailto:jane@example.com"),
        ] {
            assert_eq!(read_address(typed).as_deref(), Some(meant));
        }
        for wrong in ["", "example", "example.", "see example.com", "https://", "mailto:", "file:///a.txt", "javascript:alert(1.5)"] {
            assert_eq!(read_address(wrong), None, "{wrong}");
        }
    }
}
