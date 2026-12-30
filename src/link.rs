//! Links on a page: where they are, and where they lead.

use crate::document::{Pdf, Resolve, name_of, num_of};
use crate::form::rect;
use crate::geom::Point;
use lopdf::{Dictionary, Object, ObjectId};

/// Lists of names are divided into parts. Damaged files may even do so in circles.
const MAX_PARTS: usize = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// For the browser or the mail program.
    Address(String),
    /// A page of the same file, and how far down on it, in points as displayed.
    Page { page: ObjectId, down: f64 },
}

/// Where the link at a point in page space leads. The last one is on top.
pub fn at(pdf: &Pdf, page: ObjectId, (x, y): Point) -> Option<Target> {
    let Some(Object::Array(all)) = pdf.doc.look(pdf.page_dict(page), b"Annots") else { return None };
    let is_here = |link: &&Dictionary| {
        let area = rect(pdf, link).filter(|_| name_of(pdf.doc.look(link, b"Subtype")).as_deref() == Some("Link"));
        area.is_some_and(|a| (a.x0..=a.x1).contains(&x) && (a.y0..=a.y1).contains(&y))
    };
    let link = all.iter().rev().filter_map(|o| pdf.doc.dict(o)).find(is_here)?;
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
    use super::address;

    #[test]
    fn only_addresses_for_a_browser_or_mail_program_are_opened() {
        assert_eq!(address(b" https://example.com/a?b=c ").as_deref(), Some("https://example.com/a?b=c"));
        assert_eq!(address(b"MAILTO:jane@example.com").as_deref(), Some("MAILTO:jane@example.com"));
        assert_eq!(address(b"www.example.com").as_deref(), Some("https://www.example.com"));
        for other in ["file:///Applications/Calculator.app", "javascript:alert(1)", "ssh://example.com", "readme.txt", ""] {
            assert_eq!(address(other.as_bytes()), None, "{other}");
        }
    }
}
