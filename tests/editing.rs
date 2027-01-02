//! End-to-end tests: edit, save, reload, render – and compare pixels.

use rusticpdf::document::{PageSize, Pdf, Resolve};
use rusticpdf::edit;
use rusticpdf::geom::{Affine, Quad, quad_contains, quad_of};
use rusticpdf::group::in_area;
use rusticpdf::pdfium::{Engine, Image, PasswordNeeded, View};
use rusticpdf::picture::NewPicture;
use rusticpdf::scene::{Granularity, Scene, Selection};
use rusticpdf::shape::{Shape, Style, stretch};
use rusticpdf::shrink::{self, Quality};
use std::collections::HashSet;
use std::sync::LazyLock;

static ENGINE: LazyLock<Engine> = LazyLock::new(|| Engine::start().unwrap());

const FORMS: &[u8] = include_bytes!("fixtures/forms_and_clips.pdf");
const CHROME: &[u8] = include_bytes!("fixtures/chrome.pdf");
const SCALE: f64 = 2.0;

fn open(bytes: &[u8]) -> Pdf {
    Pdf::open(bytes, &ENGINE).unwrap()
}

fn scene(pdf: &Pdf, page: usize) -> Scene {
    Scene::build(pdf, pdf.pages()[page], &ENGINE.std_widths)
}

fn render(bytes: Vec<u8>, page: usize, size: (f64, f64)) -> Image {
    let px = [(size.0 * SCALE) as f32, (size.1 * SCALE) as f32];
    let view = View { page_px: px, origin: [0.0; 2], size: px.map(|v| v as u32) };
    ENGINE.run(move |p| p.render(&bytes, page, view)).unwrap()
}

fn shot(pdf: &Pdf, page: usize) -> Image {
    render(pdf.to_bytes().unwrap(), page, pdf.page_box(pdf.pages()[page]).size())
}

/// Pixels that differ clearly, not counting those inside `ignore` (page space).
fn diff(pdf: &Pdf, page: usize, a: &Image, b: &Image, ignore: &[Quad]) -> usize {
    assert_eq!(a.size, b.size);
    let to_page = pdf.page_box(pdf.pages()[page]).to_view().invert().unwrap();
    let w = a.size[0] as usize;
    let pairs = a.rgba.as_chunks::<4>().0.iter().zip(b.rgba.as_chunks::<4>().0).enumerate();
    pairs
        .filter(|(_, (p, q))| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > 24))
        .filter(|(i, _)| {
            let p = to_page.apply(((i % w) as f64 / SCALE, (i / w) as f64 / SCALE));
            !ignore.iter().any(|q| quad_contains(q, p, 2.5))
        })
        .count()
}

fn lines(s: &Scene) -> Vec<String> {
    (0..s.lines.len()).map(|i| s.text(i, 0..s.lines[i].units.len())).collect()
}

fn find(s: &Scene, text: &str) -> Selection {
    for (i, l) in lines(s).iter().enumerate() {
        if let Some(at) = l.find(text) {
            let (mut pos, mut start, mut end) = (0, None, 0);
            for (u, unit) in s.lines[i].units.iter().enumerate() {
                if pos >= at && pos < at + text.len() {
                    start.get_or_insert(u);
                    end = u + 1;
                }
                pos += unit.text.len();
            }
            return Selection::Text { line: i, units: start.unwrap()..end };
        }
    }
    panic!("{text:?} not found in {:#?}", lines(s));
}

fn replace(pdf: &mut Pdf, page: usize, old: &str, new: &str) -> edit::Notes {
    let s = scene(pdf, page);
    let Selection::Text { line, units } = find(&s, old) else { unreachable!() };
    let notes = edit::replace_text(pdf, &s, line, &units, new).unwrap().notes;
    assert!(pdf.commit("text"));
    notes
}

#[test]
fn reads_lines_words_and_nested_content() {
    let s = scene(&open(FORMS), 0);
    assert_eq!(lines(&s), ["Hello standard font world", "Text nested in a form"]);
    assert_eq!(s.pictures.len(), 2);

    let pdf = open(CHROME);
    let s = scene(&pdf, 0);
    let l = lines(&s);
    assert!(l.contains(&"Quarterly report".to_string()), "{l:#?}");
    let wanted = "The quick brown fox jumps over the lazy dog, and justified text makes the spacing";
    assert!(l.contains(&wanted.to_string()), "{l:#?}");
    let Selection::Text { line, units } = find(&s, "fox") else { unreachable!() };
    let u = &s.lines[line].units[units.clone()];
    let p = s.lines[line].frame.apply(((u[1].x0 + u[1].x1) / 2.0, 2.0));
    assert_eq!(s.hit(p, Granularity::Word, 0.0), Some(Selection::Text { line, units: units.clone() }));
    let letter = Selection::Text { line, units: units.start + 1..units.start + 2 };
    assert_eq!(s.hit(p, Granularity::Letter, 0.0), Some(letter));
}

#[test]
fn saving_without_edits_changes_nothing_visible() {
    for bytes in [FORMS, CHROME] {
        let pdf = open(bytes);
        for page in 0..pdf.pages().len() {
            let size = pdf.page_box(pdf.pages()[page]).size();
            let before = render(bytes.to_vec(), page, size);
            assert_eq!(diff(&pdf, page, &before, &shot(&pdf, page), &[]), 0);
            // The preview shown while editing has to match the saved file.
            let preview = render(pdf.single_page(pdf.pages()[page]), 0, size);
            assert_eq!(diff(&pdf, page, &before, &preview, &[]), 0);
        }
    }
}

/// The exact case where PDFium's own editing loses gradients and shadows.
#[test]
fn text_edit_leaves_the_rest_of_the_page_untouched() {
    for (bytes, old, new) in [
        (CHROME, "Quarterly report", "Quarterly tropre"),
        (CHROME, "fox", "cat"),
        (CHROME, "gradient", "great dinner"),
        (FORMS, "nested", "tested"),
        (FORMS, "standard", "Größe 5€"),
    ] {
        let mut pdf = open(bytes);
        let (before, s) = (shot(&pdf, 0), scene(&pdf, 0));
        let Selection::Text { line, .. } = find(&s, old) else { unreachable!() };
        let old_quad = s.quad(&Selection::Text { line, units: 0..s.lines[line].units.len() });
        let notes = replace(&mut pdf, 0, old, new);
        assert!(notes.missing.is_empty());

        let saved = open(&pdf.to_bytes().unwrap());
        let s = scene(&saved, 0);
        let Selection::Text { line, .. } = find(&s, new) else { unreachable!() };
        let new_quad = s.quad(&Selection::Text { line, units: 0..s.lines[line].units.len() });
        let after = shot(&saved, 0);
        assert!(diff(&pdf, 0, &before, &after, &[]) > 50, "{new}: nothing changed");
        assert_eq!(diff(&pdf, 0, &before, &after, &[old_quad, new_quad]), 0, "{new}: collateral damage");
    }
}

#[test]
fn letters_missing_from_a_subset_font_use_a_stand_in() {
    let mut pdf = open(CHROME);
    let notes = replace(&mut pdf, 0, "report", "XYZ ÄÖ");
    assert!(notes.substitute.is_some() && notes.missing.is_empty(), "{notes:?}");
    // Again, after saving: the stand-in is now a font of the document.
    let mut pdf = open(&pdf.to_bytes().unwrap());
    find(&scene(&pdf, 0), "Quarterly XYZ ÄÖ");
    let notes = replace(&mut pdf, 0, "XYZ", "ZYX");
    assert_eq!(notes, edit::Notes::default());
    let notes = replace(&mut pdf, 0, "ZYX", "QWK");
    assert!(notes.substitute.is_some());
    find(&scene(&open(&pdf.to_bytes().unwrap()), 0), "Quarterly QWK ÄÖ");
    // Only a few letters are embedded, not the whole font.
    assert!(pdf.to_bytes().unwrap().len() < CHROME.len() + 60_000);
}

#[test]
fn following_words_move_and_untouched_ones_keep_their_font() {
    let mut pdf = open(CHROME);
    let s = scene(&pdf, 0);
    let x = |s: &Scene, w: &str| s.quad(&find(s, w))[0].0;
    let (fox, dog, the) = (x(&s, "fox"), x(&s, "lazy"), x(&s, "The"));
    replace(&mut pdf, 0, "brown", "brown brown");
    let s = scene(&pdf, 0);
    let moved = x(&s, "fox") - fox;
    assert!(moved > 20.0);
    assert!((x(&s, "lazy") - dog - moved).abs() < 0.01);
    assert_eq!(x(&s, "The"), the);
    let l = lines(&s).into_iter().find(|l| l.starts_with("The quick")).unwrap();
    assert_eq!(l, "The quick brown brown fox jumps over the lazy dog, and justified text makes the spacing");
}

fn rotated(pdf: &mut Pdf, sel: &Selection, deg: f64) -> (Quad, Quad) {
    let s = scene(pdf, 0);
    let m = Affine::rotate_deg(deg).around(s.center(sel));
    let old = s.quad(sel);
    edit::transform(pdf, &s, sel, &m).unwrap();
    assert!(pdf.commit("rotate"));
    (old, old.map(|p| m.apply(p)))
}

#[test]
fn pictures_rotate_by_fractions_with_their_clip() {
    for (bytes, index) in [(CHROME, 0), (FORMS, 0), (FORMS, 1)] {
        let mut pdf = open(bytes);
        let before = shot(&pdf, 0);
        let sel = Selection::Picture(index);
        let s = scene(&pdf, 0);
        assert_eq!(s.angle(&sel), 0.0);
        let (old, new) = rotated(&mut pdf, &sel, 12.3);
        let saved = open(&pdf.to_bytes().unwrap());
        let s = scene(&saved, 0);
        assert!((s.angle(&sel) - 12.3).abs() < 1e-3);
        for (a, b) in s.quad(&sel).iter().zip(new) {
            assert!((a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01);
        }
        let after = shot(&saved, 0);
        assert!(diff(&pdf, 0, &before, &after, &[]) > 200);
        assert_eq!(diff(&pdf, 0, &before, &after, &[old, new]), 0);
        // Turning back restores the page: nothing was cut off on the way.
        rotated(&mut pdf, &sel, -12.3);
        let left = diff(&pdf, 0, &before, &shot(&pdf, 0), &[]);
        assert!(left < 40, "{index}: {left} pixels differ");
    }
}

#[test]
fn many_small_steps_stay_exact_and_small() {
    let mut pdf = open(CHROME);
    let size = pdf.to_bytes().unwrap().len();
    let sel = Selection::Picture(0);
    for _ in 0..100 {
        rotated(&mut pdf, &sel, 0.1);
    }
    assert!((scene(&pdf, 0).angle(&sel) - 10.0).abs() < 0.01);
    assert!(pdf.to_bytes().unwrap().len() < size + 40_000);
}

#[test]
fn single_letters_can_be_turned_and_colored() {
    let mut pdf = open(FORMS);
    let before = shot(&pdf, 0);
    let s = scene(&pdf, 0);
    let Selection::Text { line, units } = find(&s, "nested") else { unreachable!() };
    let one = units.start + 2..units.start + 3;
    let sel = Selection::Text { line, units: one.clone() };
    let quad = s.quad(&sel);
    edit::set_color(&mut pdf, &s, &sel, [1.0, 0.0, 0.0]).unwrap();
    pdf.commit("color");
    let red = shot(&pdf, 0);
    assert!(diff(&pdf, 0, &before, &red, &[]) > 5);
    assert_eq!(diff(&pdf, 0, &before, &red, &[quad]), 0);
    let s = scene(&pdf, 0);
    let sel = s.find_near(&sel, &quad).unwrap();
    assert_eq!(s.angle(&sel), 0.0);
    let (old, new) = rotated(&mut pdf, &sel, 30.0);
    assert_eq!(diff(&pdf, 0, &before, &shot(&pdf, 0), &[old, new]), 0);
}

#[test]
fn deleted_content_is_gone_from_the_file() {
    let mut pdf = open(FORMS);
    let s = scene(&pdf, 0);
    edit::delete(&mut pdf, &s, &find(&s, "standard")).unwrap();
    pdf.commit("delete");
    let s = scene(&pdf, 0);
    find(&s, "Hello font world");
    edit::delete(&mut pdf, &s, &Selection::Picture(1)).unwrap();
    pdf.commit("delete");
    let out = open(&pdf.to_bytes().unwrap());
    assert_eq!(scene(&out, 0).pictures.len(), 1);
    for o in out.doc.objects.values() {
        if let Some(d) = out.doc.stream_data(o) {
            assert!(!d.windows(8).any(|w| w == b"standard"));
        }
    }
}

#[test]
fn undo_redo_and_rollback() {
    let mut pdf = open(CHROME);
    let original = (pdf.doc.objects.clone(), pdf.pages().to_vec());
    assert!(!pdf.is_dirty());
    replace(&mut pdf, 0, "fox", "Zebra");
    let edited = pdf.to_bytes().unwrap();
    assert!(pdf.is_dirty());
    let s = scene(&pdf, 0);
    edit::delete(&mut pdf, &s, &Selection::Picture(0)).unwrap();
    pdf.rollback();
    assert_eq!(pdf.to_bytes().unwrap(), edited);
    assert!(pdf.undo().is_some());
    assert!(!pdf.is_dirty());
    assert!(original == (pdf.doc.objects.clone(), pdf.pages().to_vec()));
    assert!(pdf.redo().is_some());
    assert_eq!(pdf.to_bytes().unwrap(), edited);
}

#[test]
fn pages_are_inserted_moved_and_deleted() {
    let mut pdf = open(FORMS);
    let other = open(CHROME);
    let first = pdf.pages()[0];
    let new = pdf.insert_document(&other, 1);
    pdf.commit("insert");
    assert_eq!((pdf.pages().len(), pdf.pages()[1]), (3, new[0]));
    // Inserting the same file again must give independent pages.
    pdf.insert_document(&other, 3);
    pdf.commit("insert");
    let saved = open(&pdf.to_bytes().unwrap());
    assert_eq!(saved.pages().len(), 4);
    for page in [1, 3] {
        assert_eq!(diff(&saved, page, &shot(&other, 0), &shot(&saved, page), &[]), 0);
    }
    replace(&mut pdf, 1, "Quarterly", "Yearly");
    find(&scene(&pdf, 3), "Quarterly");

    pdf.move_pages(&HashSet::from([first]), 4);
    pdf.commit("move");
    assert_eq!(pdf.pages()[3], first);
    assert!(pdf.delete_pages(&pdf.pages().iter().copied().collect()).is_err());
    pdf.delete_pages(&HashSet::from([first])).unwrap();
    pdf.commit("delete");
    let out = open(&pdf.to_bytes().unwrap());
    assert_eq!(out.pages().len(), 3);
    for o in out.doc.objects.values() {
        if let Some(d) = out.doc.stream_data(o) {
            assert!(!d.windows(8).any(|w| w == b"standard"), "deleted page is still in the file");
        }
    }
    for _ in 0..5 {
        assert!(pdf.undo().is_some());
    }
    assert!(!pdf.is_dirty() && pdf.pages().len() == 2);
}

#[test]
fn a_copied_page_brings_only_what_is_on_it() {
    let source = open(FORMS);
    let second = source.pages()[1];
    let copy = source.extract(&HashSet::from([second])).unwrap();
    assert_eq!(copy.pages(), [second]);
    assert!(!source.is_dirty() && source.pages().len() == 2);
    let mut pdf = open(CHROME);
    pdf.insert_document(&copy, 1);
    pdf.commit("Paste pages");
    let saved = open(&pdf.to_bytes().unwrap());
    assert_eq!(saved.pages().len(), 2);
    assert_eq!(diff(&saved, 1, &shot(&source, 1), &shot(&saved, 1), &[]), 0);
    for doc in [&copy.doc, &saved.doc] {
        let has_other = |o| doc.stream_data(o).is_some_and(|d| d.windows(8).any(|w| w == b"standard"));
        assert!(!doc.objects.values().any(has_other), "the other page came along");
    }
}

#[test]
fn copied_pages_become_a_document_of_their_own() {
    let mut source = open(FORMS);
    let root = source.doc.trailer.get(b"Root").and_then(|r| r.as_reference()).unwrap();
    let mut catalog = source.doc.catalog().unwrap().clone();
    catalog.set("Outlines", lopdf::Dictionary::new());
    source.set(root, catalog);
    let copy = source.extract(&HashSet::from([source.pages()[1]])).unwrap();
    let mut pdf = Pdf::with_pages_of(&copy).unwrap();
    assert!(!pdf.doc.catalog().unwrap().has(b"Outlines"), "the bookmarks of the other file");
    assert!(pdf.is_dirty() && pdf.undo().is_none() && pdf.saved_position().is_none());
    let saved = open(&pdf.to_bytes().unwrap());
    assert_eq!(saved.pages().len(), 1);
    assert_eq!(diff(&saved, 0, &shot(&source, 1), &shot(&saved, 0), &[]), 0);
    pdf.mark_saved();
    assert!(!pdf.is_dirty() && pdf.saved_position() == Some(0));
}

#[test]
fn copied_text_looks_the_same_in_another_file_and_brings_nothing_else() {
    let source = open(CHROME);
    let s = scene(&source, 0);
    let title = find(&s, "Quarterly report");
    let excerpt = edit::Excerpt::new(&source, &s, &s.parts(&title)).unwrap();
    assert!(!source.is_dirty());

    // Onto an empty page, to the same place.
    let (width, height) = s.page_box.size();
    let mut pdf = Pdf::blank(width, height).unwrap();
    let quad = s.quad(&title);
    let shown = quad.map(|p| s.page_box.to_view().apply(p));
    let corner = shown.iter().fold((f64::MAX, f64::MAX), |c, p| (c.0.min(p.0), c.1.min(p.1)));
    let empty = scene(&pdf, 0);
    excerpt.put(&mut pdf, &empty, corner).unwrap();
    assert!(pdf.commit("Paste text"));
    let saved = open(&pdf.to_bytes().unwrap());
    let now = scene(&saved, 0);
    assert_eq!(lines(&now), ["Quarterly report"]);
    assert_eq!(edit::new_lines(&now, 0), [0]);

    let side = |f: fn(f64, f64) -> f64, of: fn(&(f64, f64)) -> f64| quad.iter().map(of).reduce(f).unwrap();
    let (x0, x1) = (side(f64::min, |p| p.0), side(f64::max, |p| p.0));
    let (y0, y1) = (side(f64::min, |p| p.1), side(f64::max, |p| p.1));
    let around = [(-9.0, y1, 9e3, 9e3), (-9.0, -9.0, 9e3, y0), (-9.0, -9.0, x0, 9e3), (x1, -9.0, 9e3, 9e3)];
    let around = around.map(|(a, b, c, d)| quad_of(&Affine::IDENTITY, a, b, c, d));
    assert!(diff(&saved, 0, &shot(&source, 0), &shot(&saved, 0), &around) < 20);

    let is = |o: &lopdf::Object, kind: &[u8]| {
        let dict = saved.doc.dict(o);
        dict.is_some_and(|d| d.get(b"Subtype").and_then(|s| s.as_name()).is_ok_and(|s| s == kind))
    };
    let count = |kind: &[u8]| saved.doc.objects.values().filter(|o| is(o, kind)).count();
    assert_eq!((count(b"Image"), count(b"Type0")), (0, 1), "something else came along");
}

#[test]
fn a_form_with_the_name_of_a_font_is_not_copied_along() {
    use lopdf::dictionary;
    // Names only count among things of the same kind.
    let font = dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" };
    let resources = dictionary! { "Font" => dictionary! { "Logo" => font } };
    let hidden = "BT /Logo 20 Tf 10 100 Td (Secret) Tj ET";
    let source = open(&build(resources, Some(hidden), &["BT /Logo 12 Tf 20 200 Td (Public) Tj ET"]));
    let s = scene(&source, 0);
    let excerpt = edit::Excerpt::new(&source, &s, &s.parts(&find(&s, "Public"))).unwrap();
    let mut pdf = Pdf::blank(300.0, 300.0).unwrap();
    let empty = scene(&pdf, 0);
    excerpt.put(&mut pdf, &empty, (20.0, 20.0)).unwrap();
    pdf.commit("Paste text");
    let bytes = pdf.to_bytes().unwrap();
    assert_eq!(lines(&scene(&open(&bytes), 0)), ["Public"]);
    assert!(!has(&everything_in(&bytes), "Secret"), "something else came along");
}

#[test]
fn copied_shapes_bring_along_everything_they_use() {
    use lopdf::{Object, Stream, dictionary};
    let mut doc = lopdf::Document::load_mem(&build(helvetica(), None, &["\
        q /S cs 1 scn /G gs 20 200 60 40 re f Q q /Pattern cs /P scn 100 200 60 40 re f Q \
        q 60 0 0 40 180 200 cm BI /W 1 /H 1 /BPC 8 /CS /T ID \u{7f} EI Q"])).unwrap();
    let tint = dictionary! {
        "FunctionType" => 2, "Domain" => vec![0.into(), 1.into()], "N" => 1,
        "C0" => vec![1.into(), 1.into(), 1.into()], "C1" => vec![1.into(), 0.into(), 0.into()],
    };
    let ink = vec!["Separation".into(), Object::from("Ink"), "DeviceRGB".into(), tint.into()];
    let four = |a: i64, b: i64, c: i64, d: i64| Object::from([a, b, c, d].map(Object::from).to_vec());
    let tile = doc.add_object(Stream::new(dictionary! {
        "Type" => "Pattern", "PatternType" => 1, "PaintType" => 1, "TilingType" => 1, "BBox" => four(0, 0, 10, 10),
        "XStep" => 10, "YStep" => 10, "Resources" => dictionary! {},
    }, b"0 0 1 rg 0 0 5 5 re f".to_vec()));
    for o in doc.objects.values_mut() {
        if let Object::Dictionary(d) = o
            && d.has(b"Font")
        {
            d.set("ColorSpace", dictionary! { "S" => ink.clone(), "T" => ink.clone() });
            d.set("ExtGState", dictionary! { "G" => dictionary! { "ca" => 0.5 } });
            d.set("Pattern", dictionary! { "P" => tile });
        }
    }
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();
    let source = open(&bytes);
    let s = scene(&source, 0);
    let sel = in_area(&s, [(0.0, 0.0), (300.0, 300.0)], Granularity::Paragraph).unwrap();
    let Selection::Group(group) = &sel else { panic!("{sel:?}") };
    let mut pdf = Pdf::blank(300.0, 300.0).unwrap();
    let shown = s.quads(&sel).into_iter().flatten().map(|p| s.page_box.to_view().apply(p));
    let corner = shown.fold((f64::MAX, f64::MAX), |c, p| (c.0.min(p.0), c.1.min(p.1)));
    let empty = scene(&pdf, 0);
    edit::Excerpt::of(&source, &s, group).unwrap().put(&mut pdf, &empty, corner).unwrap();
    pdf.commit("Paste");
    let (before, after) = (shot(&source, 0), shot(&pdf, 0));
    let is_colored = |x: f64| {
        let at = ((300.0 - 212.0) * SCALE) as usize * before.size[0] as usize + (x * SCALE) as usize;
        before.rgba[at * 4..][..3].iter().any(|c| *c < 250)
    };
    assert!([50.0, 102.0, 210.0].into_iter().all(is_colored), "nothing is drawn");
    assert_eq!(diff(&pdf, 0, &before, &after, &[]), 0);
}

#[test]
fn everything_on_a_page_can_be_copied_moved_and_deleted_together() {
    let source = open(CHROME);
    let s = scene(&source, 0);
    let (width, height) = s.page_box.size();
    let sel = in_area(&s, [(0.0, 0.0), (width, height)], Granularity::Paragraph).unwrap();
    let Selection::Group(group) = &sel else { panic!("{sel:?}") };
    assert!(!group.text.is_empty() && !group.pictures.is_empty());

    // Onto an empty page, to the same place.
    let excerpt = edit::Excerpt::of(&source, &s, group).unwrap();
    let mut pdf = Pdf::blank(width, height).unwrap();
    let shown = s.quads(&sel).into_iter().flatten().map(|p| s.page_box.to_view().apply(p));
    let corner = shown.fold((f64::MAX, f64::MAX), |c, p| (c.0.min(p.0), c.1.min(p.1)));
    let empty = scene(&pdf, 0);
    excerpt.put(&mut pdf, &empty, (corner.0.max(0.0), corner.1.max(0.0))).unwrap();
    assert!(pdf.commit("Paste"));
    let saved = open(&pdf.to_bytes().unwrap());
    assert_eq!(scene(&saved, 0).pictures.len(), group.pictures.len());
    assert!(diff(&saved, 0, &shot(&source, 0), &shot(&saved, 0), &[]) < 20);

    let mut pdf = open(CHROME);
    let m = Affine::translate(4.0, -3.0);
    edit::transform(&mut pdf, &s, &sel, &m).unwrap();
    assert!(pdf.commit("Move"));
    let now = scene(&pdf, 0);
    let Some(Selection::Group(moved)) = now.follow(&s, &sel, &m) else { panic!("it is lost") };
    let left = |s: &Scene, line: usize| s.lines[line].frame.e;
    assert!((left(&now, moved.text[0].0) - left(&s, group.text[0].0) - 4.0).abs() < 0.01);

    let mut pdf = open(CHROME);
    edit::delete(&mut pdf, &s, &sel).unwrap();
    assert!(pdf.commit("Delete"));
    let now = scene(&pdf, 0);
    assert!(now.pictures.is_empty() && lines(&now).iter().all(|l| l.trim().is_empty()), "{:?}", lines(&now));
}

#[test]
fn an_empty_page_can_be_written_on_and_saved() {
    let mut pdf = open(FORMS);
    let first = pdf.pages()[0];
    let mut dict = pdf.page_dict(first).clone();
    dict.set("Rotate", 90);
    pdf.set(first, dict);
    pdf.commit("turn");
    let new = pdf.add_page(first, PageSize::Same);
    assert_eq!((pdf.pages().len(), pdf.pages()[1]), (3, new));
    assert_eq!(pdf.page_box(new), pdf.page_box(first));
    assert!(pdf.commit("add"));
    let s = scene(&pdf, 1);
    assert!(s.lines.is_empty() && s.pictures.is_empty());
    edit::add_text(&mut pdf, &s, &edit::NewText::like(&s, (50.0, 60.0))).unwrap();
    pdf.commit("write");
    let saved = open(&pdf.to_bytes().unwrap());
    assert_eq!((saved.pages().len(), lines(&scene(&saved, 1))), (3, vec![edit::PLACEHOLDER.to_string()]));
    assert_ne!(lines(&scene(&saved, 0)), lines(&scene(&saved, 1)), "the first page is not affected");
}

#[test]
fn an_empty_page_in_a_paper_size_takes_nothing_from_the_page_before() {
    let mut pdf = open(FORMS);
    let first = pdf.pages()[0];
    pdf.rotate_pages(&HashSet::from([first]), 90);
    for (name, size) in PageSize::PAPER {
        let PageSize::Points(width, height) = size else { panic!("{name} has no size") };
        pdf.add_page(first, size);
        assert!(pdf.commit("add"));
        let saved = open(&pdf.to_bytes().unwrap());
        let page = saved.page_box(saved.pages()[1]);
        assert_eq!((page.size(), page.rotate), ((width, height), 0), "{name}");
    }
}

#[test]
fn save_is_atomic_and_keeps_the_original_on_failure() {
    let dir = std::env::temp_dir().join(format!("rusticpdf-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.pdf");
    std::fs::write(&path, CHROME).unwrap();
    let mut pdf = Pdf::open_path(&path, &ENGINE).unwrap();
    replace(&mut pdf, 0, "fox", "cat");
    pdf.save(&path, &ENGINE).unwrap();
    assert!(!pdf.is_dirty());
    find(&scene(&Pdf::open_path(&path, &ENGINE).unwrap(), 0), "brown cat jumps");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "temporary file left behind");
    replace(&mut pdf, 0, "cat", "dog");
    assert!(pdf.save(&dir.join("missing/b.pdf"), &ENGINE).is_err());
    assert!(pdf.is_dirty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn broken_files_give_errors_or_are_repaired() {
    assert!(Pdf::open(b"not a pdf", &ENGINE).is_err());
    assert!(Pdf::open(b"", &ENGINE).is_err());
    // Cut off the cross-reference table: still recoverable.
    let pdf = open(&FORMS[..FORMS.len() - 300]);
    assert_eq!(pdf.pages().len(), 2);
}

/// A PDF with exactly these objects, the first of which is the catalog.
fn raw(objects: &[&str]) -> Vec<u8> {
    let (mut out, mut table) = (String::from("%PDF-1.7\n"), String::from("0000000000 65535 f \n"));
    for (i, o) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
    }
    let (n, start) = (objects.len() + 1, out.len());
    out += &format!("xref\n0 {n}\n{table}trailer\n<</Size {n}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n");
    out.into_bytes()
}

/// The parser leaves them out without an error. Saving used to lose them for good.
#[test]
fn parts_that_only_pdfium_can_read_are_kept() {
    let content = "BT /F 20 Tf 10 20 Td (Still here) Tj ET";
    let with_length = format!("<</Length {}>>\nstream\n{content}\nendstream", content.len());
    let without_length = format!("<<>>\nstream\n{content}\nendstream");
    let font = "<</Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding>>";
    // A name must not contain a space. What is before it has to be a standard font: PDFium
    // draws the stand-in for an unknown one differently the second time.
    let bad_font = "<</Type /Font /Subtype /Type1 /BaseFont /Times-Roman New /Encoding /WinAnsiEncoding>>";
    for (content, font) in [(&with_length, font), (&without_length, font), (&with_length, bad_font)] {
        let bytes = raw(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [3 0 R] /Count 1>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 50] /Contents 4 0 R /Resources <</Font <</F 5 0 R>>>>>>",
            content,
            font,
        ]);
        let pdf = open(&bytes);
        assert_eq!(lines(&scene(&pdf, 0)), ["Still here"], "{content} {font}");
        let before = render(bytes, 0, (200.0, 50.0));
        assert!(diff(&pdf, 0, &before, &blank(&before), &[]) > 100);
        assert_eq!(diff(&pdf, 0, &before, &shot(&pdf, 0), &[]), 0);
        assert_eq!(lines(&scene(&open(&pdf.to_bytes().unwrap()), 0)), ["Still here"]);
    }
}

/// PDFium would draw 90 billion tiles.
#[test]
fn patterns_with_tiny_steps_are_drawn_in_time() {
    let bytes = raw(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1>>",
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources <</Pattern <</P 5 0 R>>>>>>",
        "<</Length 40>>\nstream\n/Pattern cs /P scn 0 0 300 300 re f     \nendstream",
        "<</PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 0.001 /YStep 0.001 /Resources <<>> /Length 14>>\n\
         stream\n0 0 10 10 re f\nendstream",
    ]);
    let pdf = open(&bytes);
    let image = render(pdf.single_page(pdf.pages()[0]), 0, (300.0, 300.0));
    assert!(image.rgba.as_chunks::<4>().0.iter().all(|p| p[0] < 64));
    // Only for the screen. The file stays as it is.
    let saved = open(&pdf.to_bytes().unwrap());
    let step = saved.doc.get_object((5, 0)).unwrap().as_stream().unwrap().dict.get(b"XStep").unwrap();
    assert!((step.as_float().unwrap() - 0.001).abs() < 1e-6);
}

#[test]
fn rotated_pages_map_to_the_screen() {
    let pdf = open(FORMS);
    let s = scene(&pdf, 1);
    assert_eq!(s.page_box.rotate, 90);
    assert_eq!(s.page_box.size(), (595.0, 842.0));
    let img = shot(&pdf, 1);
    let sel = find(&s, "Rotated page two");
    assert_eq!(s.angle(&sel), -90.0);
    // All dark pixels must lie inside the quad we computed for the text.
    assert_eq!(diff(&pdf, 1, &img, &blank(&img), &[s.quad(&sel)]), 0);
    assert!(diff(&pdf, 1, &img, &blank(&img), &[]) > 100);
}

fn blank(like: &Image) -> Image {
    Image { size: like.size, rgba: vec![255; like.rgba.len()] }
}

/// A small PDF with the given page contents, all sharing `resources`.
fn build(resources: lopdf::Dictionary, form: Option<&str>, pages: &[&str]) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};
    let mut doc = Document::with_version("1.7");
    let mut resources = resources;
    if let Some(f) = form {
        let dict = dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        };
        let id = doc.add_object(Stream::new(dict, f.as_bytes().to_vec()));
        resources.set("XObject", dictionary! { "Logo" => id });
    }
    let resources = doc.add_object(resources);
    let tree = doc.new_object_id();
    let kids: Vec<Object> = pages
        .iter()
        .map(|c| {
            let content = doc.add_object(Stream::new(Default::default(), c.as_bytes().to_vec()));
            doc.add_object(dictionary! { "Type" => "Page", "Parent" => tree, "Contents" => content }).into()
        })
        .collect();
    doc.objects.insert(
        tree,
        dictionary! {
            "Type" => "Pages", "Count" => kids.len() as i64, "Kids" => kids, "Resources" => resources,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        }
        .into(),
    );
    let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    doc.trailer.set("Root", root);
    let mut out = vec![];
    doc.save_to(&mut out).unwrap();
    out
}

fn helvetica() -> lopdf::Dictionary {
    standard_font("Helvetica")
}

fn standard_font(name: &str) -> lopdf::Dictionary {
    use lopdf::dictionary;
    dictionary! { "Font" => dictionary! { "F" => dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => name, "Encoding" => "WinAnsiEncoding",
    } } }
}

#[test]
fn shared_form_changes_only_on_the_edited_page() {
    let page = "q 1 0 0 1 20 0 cm /Logo Do Q";
    let bytes = build(helvetica(), Some("BT /F 20 Tf 10 100 Td (Company) Tj ET"), &[page, page]);
    let mut pdf = open(&bytes);
    let second = shot(&pdf, 1);
    replace(&mut pdf, 0, "Company", "Enterprise");
    let saved = open(&pdf.to_bytes().unwrap());
    assert_eq!(lines(&scene(&saved, 0)), ["Enterprise"]);
    assert_eq!(lines(&scene(&saved, 1)), ["Company"]);
    assert_eq!(diff(&saved, 1, &second, &shot(&saved, 1), &[]), 0);
}

/// The font of a letter that was typed and deleted again used to stay in the file. After
/// opening it once more, the next letter brought another one.
#[test]
fn fonts_of_deleted_letters_do_not_pile_up() {
    let fonts = |pdf: &Pdf| {
        let has_file = |o: &&lopdf::Object| o.as_dict().is_ok_and(|d| d.has(b"FontFile2"));
        pdf.doc.objects.values().filter(has_file).count()
    };
    let mut pdf = open(&build(helvetica(), None, &["BT /F 20 Tf 10 100 Td (Company) Tj ET"]));
    // This one stays.
    replace(&mut pdf, 0, "Company", "Company Ж");
    for _ in 0..4 {
        pdf = open(&pdf.to_bytes().unwrap());
        replace(&mut pdf, 0, "Company", "Company Ω");
        pdf = open(&pdf.to_bytes().unwrap());
        assert_eq!(fonts(&pdf), 2);
        assert_eq!(lines(&scene(&pdf, 0)), ["Company Ω Ж"]);
        replace(&mut pdf, 0, "Company Ω", "Company");
        pdf = open(&pdf.to_bytes().unwrap());
        assert_eq!(fonts(&pdf), 1);
        assert_eq!(lines(&scene(&pdf, 0)), ["Company Ж"]);
    }
}

/// Every change makes a copy of a form and leaves out pictures that were deleted. Saving again
/// and again used to make the file larger each time, because the old ones stayed in it.
#[test]
fn what_a_change_replaces_does_not_stay_in_the_file() {
    let count = |pdf: &Pdf, kind: &[u8]| {
        let is_kind = |s: &lopdf::Stream| s.dict.get(b"Subtype").and_then(lopdf::Object::as_name).is_ok_and(|n| n == kind);
        let saved = open(&pdf.to_bytes().unwrap());
        saved.doc.objects.values().filter_map(|o| o.as_stream().ok()).filter(|s| is_kind(s)).count()
    };
    let form = "BT /F 20 Tf 10 100 Td (Company) Tj ET";
    let mut pdf = open(&build(helvetica(), Some(form), &["q 1 0 0 1 20 0 cm /Logo Do Q"]));
    for (old, new) in [("Company", "Enterprise"), ("Enterprise", "Firm"), ("Firm", "Business")] {
        replace(&mut pdf, 0, old, new);
        assert_eq!(count(&pdf, b"Form"), 1);
    }
    pdf.undo();
    assert_eq!(lines(&scene(&open(&pdf.to_bytes().unwrap()), 0)), ["Firm"]);

    let mut pdf = open(FORMS);
    let before = count(&pdf, b"Image");
    let s = scene(&pdf, 0);
    edit::delete(&mut pdf, &s, &Selection::Picture(1)).unwrap();
    pdf.commit("delete");
    assert!(count(&pdf, b"Image") < before);
    pdf.undo();
    assert_eq!(count(&pdf, b"Image"), before);
}

/// Retype the first paragraph of a page so that it gets longer.
fn lengthen(pdf: &mut Pdf, page: usize, added: &str) -> edit::Typed {
    use rusticpdf::{flow::{Flow, paragraph}, room::Room};
    let s = scene(pdf, page);
    let flow = Flow::whole(&s, &paragraph(&s, 0));
    let mut segments = flow.segments(&s);
    segments.last_mut().unwrap().text.push_str(added);
    let after = pdf.continuation(s.page).map(|(p, gap)| (std::rc::Rc::new(Scene::build(pdf, p, &ENGINE.std_widths)), gap));
    let room = Room::new(pdf, &s, &flow.lines, &[], after.as_slice()).unwrap();
    edit::retype(pdf, &s, &flow, &segments, &edit::Format::default(), Some(&room)).unwrap()
}

const PARAGRAPH: &str = "BT /F 10 Tf 12 TL 20 260 Td (Some text that was wrapped at the edge of a column) Tj T* \
    (that is not very wide, so it has two lines) Tj ET\n";
const MORE: &str = " and now it gets longer, so that it needs more lines than before";

#[test]
fn forms_move_as_a_whole_and_text_leaves_its_form() {
    // A logo below the text moves with everything in it.
    let logo = "0 0 1 rg 20 20 60 40 re f BT /F 10 Tf 25 35 Td (Logo) Tj ET";
    let page = format!("{PARAGRAPH}q 1 0 0 1 0 160 cm /Logo Do Q");
    let mut pdf = open(&build(helvetica(), Some(logo), &[&page]));
    let before = shot(&pdf, 0);
    let typed = lengthen(&mut pdf, 0, MORE);
    let s = scene(&pdf, 0);
    let down = 180.0 - s.drawings[0].area.y0 - 0.25;
    assert!(typed.cuts.is_empty() && down > 5.0, "{down}");
    assert_eq!(s.center(&find(&s, "Logo")).1.round(), (198.0 - down).round());
    // Blue where the logo is now, and not where it was.
    let after = shot(&pdf, 0);
    let blue = |i: &Image, y: f64| {
        let at = (((300.0 - y) * SCALE) as usize * i.size[0] as usize + (70.0 * SCALE) as usize) * 4;
        i.rgba[at..at + 3] == [0, 0, 255]
    };
    assert!(blue(&before, 218.0) && !blue(&before, 180.0 - down + 2.0));
    assert!(!blue(&after, 218.0) && blue(&after, 180.0 - down + 2.0));

    // The whole page in one form: its text goes to the next page, twice.
    let below: String = (0..9).map(|i| format!("BT /F 10 Tf 20 {} Td (Line {i}) Tj ET\n", 225 - 24 * i)).collect();
    let mut pdf = open(&build(helvetica(), Some(&(PARAGRAPH.to_string() + &below)), &["/Logo Do", ""]));
    let count = |pdf: &Pdf, page: usize| lines(&scene(pdf, page)).len();
    // The text of the first two pages, without spaces.
    let all = |pdf: &Pdf| [0, 1].map(|p| lines(&scene(pdf, p)).concat()).concat().replace(' ', "");
    let with = |added: &str| all(&pdf).replace("twolines", &("twolines".to_string() + &added.replace(' ', "")));
    let (once, twice) = (with(MORE), with(&MORE.repeat(3)));
    let typed = lengthen(&mut pdf, 0, MORE);
    pdf.commit("type");
    assert_eq!((typed.cuts.len(), typed.new_pages, pdf.pages().len()), (1, 1, 3));
    let moved = count(&pdf, 1);
    assert!(moved > 0);
    assert_eq!(all(&pdf), once);
    let typed = lengthen(&mut pdf, 0, &MORE.repeat(2));
    pdf.commit("type");
    assert_eq!((typed.new_pages, pdf.pages().len()), (0, 3));
    let saved = open(&pdf.to_bytes().unwrap());
    assert_eq!(all(&saved), twice);
    assert!(count(&saved, 1) > moved);
    assert!(diff(&saved, 1, &shot(&saved, 1), &blank(&shot(&saved, 1)), &[]) > 100, "visible on the new page");
}

#[test]
fn clipped_content_is_not_selectable_but_edited_text_leaves_its_clip() {
    let cell = "q 20 90 60 30 re W n BT /F 20 Tf 22 100 Td (Cell) Tj ET Q \
                q 200 200 10 10 re W n BT /F 20 Tf 22 20 Td (Hidden) Tj ET Q \
                BT /F 20 Tf 22 250 Td (Below) Tj ET";
    let bytes = build(helvetica(), None, &[cell]);
    let mut pdf = open(&bytes);
    assert_eq!(lines(&scene(&pdf, 0)), ["Cell", "Below"]);
    let before = shot(&pdf, 0);
    replace(&mut pdf, 0, "Cell", "Cell with more text");
    let s = scene(&pdf, 0);
    let quad = s.quad(&find(&s, "Cell with more text"));
    let after = shot(&pdf, 0);
    assert_eq!(diff(&pdf, 0, &before, &after, &[quad]), 0);
    // The part beyond the old cell is really drawn.
    let old_cell = [(20.0, 90.0), (80.0, 90.0), (80.0, 120.0), (20.0, 120.0)];
    assert!(diff(&pdf, 0, &before, &after, &[old_cell]) > 100);
}

#[test]
fn letters_without_a_width_do_not_pile_up() {
    let mut res = helvetica();
    let font = res.get_mut(b"Font").unwrap().as_dict_mut().unwrap().get_mut(b"F").unwrap().as_dict_mut().unwrap();
    font.set("FirstChar", 65);
    font.set("LastChar", 66);
    font.set("Widths", vec![667.into(), 667.into()]);
    let mut pdf = open(&build(res, None, &["BT /F 20 Tf 22 100 Td (AB) Tj ET"]));
    replace(&mut pdf, 0, "AB", "AB test");
    let s = scene(&pdf, 0);
    let quad = s.quad(&find(&s, "test"));
    assert!(quad[1].0 - quad[0].0 > 25.0, "{quad:?}");
}

#[test]
fn word_gaps_without_space_characters_are_spaces() {
    // The way LaTeX writes: kerning inside words, big gaps between them.
    let mut pdf = open(&build(helvetica(), None, &["BT /F 20 Tf 22 100 Td [(T)80(wo)-333(w)10(ords)] TJ (!) Tj ET"]));
    assert_eq!(lines(&scene(&pdf, 0)), ["Two words!"]);
    replace(&mut pdf, 0, "Two words!", "Two good words!");
    assert_eq!(lines(&scene(&pdf, 0)), ["Two good words!"]);
    // Kerning of untouched letters is still there.
    let content = String::from_utf8(pdf.page_content(pdf.pages()[0]).data).unwrap();
    assert!(content.contains("<54>80 <776F>") && content.contains(">10 <6F726473>"), "{content}");
}

#[test]
fn two_corrections_in_one_line_keep_the_styles_between_them() {
    let mut pdf = open(CHROME);
    let s = scene(&pdf, 0);
    let fonts = |s: &Scene, w: &str| {
        let Selection::Text { line, units } = find(s, w) else { unreachable!() };
        s.fonts[s.run_of(line, &units).font].name.clone()
    };
    let (bold, italic) = (fonts(&s, "fox"), fonts(&s, "lazy"));
    let old = "The quick brown fox jumps over the lazy dog, and justified text makes the spacing";
    let new = "Then quick brown fox jumps over the lazy dog, and justified text the makes spacing";
    replace(&mut pdf, 0, old, new);
    let s = scene(&pdf, 0);
    assert!(lines(&s).contains(&new.into()), "{:#?}", lines(&s));
    assert_eq!((fonts(&s, "fox"), fonts(&s, "lazy")), (bold, italic));
}

/// Cursor positions must match where the letters really end up.
#[test]
fn carets_match_the_new_layout() {
    for new in [
        "The quick brown fox jumps over the lazy dog, and justified text makes the spacing",
        "The quick brow fox jumps over the lazy dog, and justified text makes the spacing",
        "A quick brown Zebra jumps over xthe lazy dog, and justified tXXt makes the",
        "he quick",
        "Something completely different",
        "",
    ] {
        let mut pdf = open(CHROME);
        let s = scene(&pdf, 0);
        let Selection::Text { line, .. } = find(&s, "quick") else { unreachable!() };
        let l = &s.lines[line];
        let carets = edit::replace_text(&mut pdf, &s, line, &(0..l.units.len()), new).unwrap().carets;
        assert_eq!(carets.len(), new.chars().count() + 1);
        if new.is_empty() {
            continue;
        }
        let after = scene(&pdf, 0);
        let Selection::Text { line: i, units } = find(&after, new) else { unreachable!() };
        assert_eq!(units, 0..after.lines[i].units.len());
        let to_old = after.lines[i].frame.then(&l.frame.invert().unwrap());
        let mut c = 0;
        for u in &after.lines[i].units {
            let x = to_old.apply((u.x0, 0.0)).0;
            assert!((x - carets[c]).abs() < 0.05, "{new:?} at {c} {:?}: {x} vs {}", u.text, carets[c]);
            c += u.text.chars().count();
        }
    }
}

/// Italic letters reach beyond their width at the top. A straight cursor would cover them.
#[test]
fn the_cursor_leans_like_the_letters() {
    let slants = |font: &str, content: &str| {
        let mut pdf = open(&build(standard_font(font), None, &[content]));
        let s = scene(&pdf, 0);
        edit::replace_text(&mut pdf, &s, 0, &(0..s.lines[0].units.len()), "Business.").unwrap().slants
    };
    let normal = "BT /F 20 Tf 10 100 Td (Company) Tj ET";
    let slanted = "BT /F 20 Tf 1 0 0.3 1 10 100 Tm (Company) Tj ET";
    assert_eq!(slants("Helvetica", normal), [0.0; 10]);
    assert!(slants("Helvetica-Oblique", normal).iter().all(|s| *s > 0.2));
    assert!(slants("Helvetica", slanted).iter().all(|s| (s - 0.3).abs() < 1e-6));
}

#[test]
fn a_shortened_history_still_knows_about_unsaved_changes() {
    let mut pdf = open(FORMS);
    let first = pdf.pages()[0];
    for i in 0..203 {
        pdf.move_pages(&HashSet::from([first]), if i % 2 == 0 { 2 } else { 0 });
        assert!(pdf.commit("move"));
    }
    assert_eq!((pdf.history().count(), pdf.history_position(), pdf.saved_position()), (200, 200, None));
    while pdf.undo().is_some() {}
    // Three changes are still in the document.
    assert_eq!(pdf.pages()[1], first);
    assert!(pdf.is_dirty() && pdf.history_is_cut());
    pdf.mark_saved();
    assert_eq!((pdf.saved_position(), pdf.is_dirty()), (Some(0), false));
    assert!(pdf.redo().is_some() && pdf.is_dirty());
}

/// Compression from the time before Flate, which came with PDF 1.2.
mod old {
    pub fn lzw(data: &[u8]) -> Vec<u8> {
        let (mut out, mut acc, mut bits) = (vec![], 0u32, 0);
        let mut put = |code: usize, width: u32| {
            acc = acc << width | code as u32;
            bits += width;
            while bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
                acc &= (1 << bits) - 1;
            }
        };
        let mut table = std::collections::HashMap::<Vec<u8>, usize>::new();
        let code = |t: &std::collections::HashMap<Vec<u8>, usize>, s: &[u8]| match s {
            [b] => *b as usize,
            _ => t[s],
        };
        // The reader is one entry behind, and PDF wants the width to grow one
        // code early.
        let width = |next: usize| if next < 512 { 9 } else if next < 1024 { 10 } else if next < 2048 { 11 } else { 12 };
        let (mut next, mut s) = (258, vec![]);
        put(256, 9);
        for &b in data {
            let mut longer = s.clone();
            longer.push(b);
            if longer.len() == 1 || table.contains_key(&longer) {
                s = longer;
                continue;
            }
            put(code(&table, &s), width(next));
            table.insert(longer, next);
            next += 1;
            if next == 4094 {
                put(256, 12);
                table.clear();
                next = 258;
            }
            s = vec![b];
        }
        put(code(&table, &s), width(next));
        put(257, width(next + 1));
        put(0, 7);
        out
    }

    pub fn ascii85(data: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        for c in data.chunks(4) {
            let mut four = [0; 4];
            four[..c.len()].copy_from_slice(c);
            let mut n = u32::from_be_bytes(four);
            let mut five = [0; 5];
            for d in five.iter_mut().rev() {
                *d = (n % 85) as u8 + b'!';
                n /= 85;
            }
            if c == [0; 4] { out.push(b'z') } else { out.extend(&five[..c.len() + 1]) }
            if out.len() % 70 < 5 {
                out.push(b'\r');
            }
        }
        out.extend(b"~>");
        out
    }

    pub fn hex(data: &[u8]) -> Vec<u8> {
        data.iter().flat_map(|b| format!("{b:02x}").into_bytes()).chain(*b">").collect()
    }

    pub fn run_length(data: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = data.chunks(128).flat_map(|c| [&[c.len() as u8 - 1], c].concat()).collect();
        out.push(128);
        out
    }

    /// A file as programs wrote it in the nineties: lines ending in CR, fonts
    /// without widths, things inherited from the page tree, inline pictures.
    pub fn file(version: &str, filter: &str, pack: fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
        let filler: String = (0..400).map(|i| format!("0.{} g 40 {} 3 1 re f\r", i % 10, 20 + i % 97)).collect();
        let first = format!(
            "{filler}0 g BT /F1 18 Tf 72 700 Td 20 TL (Old report from 1994) Tj (Second line here) ' 1 0 (Third line here) \" ET\r\
             BT /F2 14 Tf 72 600 Td [(Ti) 20 (mes text)] TJ ET\r\
             q 60 0 0 60 300 500 cm BI /W 2 /H 2 /BPC 8 /CS /RGB /F /AHx ID ff000000ff000000ffffff00> EI Q\r"
        );
        let picture: Vec<u8> = (0..32 * 32).map(|i| (i % 32 * 8) as u8).collect();
        let stream = |dict: &str, data: &[u8]| {
            let d = pack(data);
            [format!("<<{dict} /Filter {filter} /Length {}>>\rstream\r\n", d.len()).as_bytes(), &d, b"\rendstream"].concat()
        };
        let objects: Vec<Vec<u8>> = vec![
            b"<</Type /Catalog /Pages 2 0 R>>".into(),
            b"<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] /Resources 4 0 R>>".into(),
            b"<</Type /Page /Parent 2 0 R /Contents [5 0 R 6 0 R]>>".into(),
            b"<</ProcSet [/PDF /Text /ImageC] /Font <</F1 7 0 R /F2 8 0 R>> /XObject <</Im1 9 0 R>>>>".into(),
            stream("", first.as_bytes()),
            stream("", b"q 100 0 0 100 100 300 cm /Im1 Do Q\r"),
            b"<</Type /Font /Subtype /Type1 /Name /F1 /BaseFont /Helvetica>>".into(),
            b"<</Type /Font /Subtype /Type1 /Name /F2 /BaseFont /Times-Roman /Encoding /MacRomanEncoding>>".into(),
            stream("/Type /XObject /Subtype /Image /Name /Im1 /Width 32 /Height 32 /BitsPerComponent 8 /ColorSpace /DeviceGray", &picture),
        ];
        let mut out = format!("%PDF-{version}\r").into_bytes();
        let mut table = format!("xref\r0 {}\r0000000000 65535 f\r\n", objects.len() + 1);
        for (i, o) in objects.iter().enumerate() {
            table += &format!("{:010} 00000 n\r\n", out.len());
            out.extend(format!("{} 0 obj\r", i + 1).bytes());
            out.extend(o);
            out.extend(b"\rendobj\r");
        }
        let at = out.len();
        out.extend(table.bytes());
        out.extend(format!("trailer\r<</Size {} /Root 1 0 R>>\rstartxref\r{at}\r%%EOF\r", objects.len() + 1).bytes());
        out
    }
}

#[test]
fn old_versions_can_be_edited() {
    type Pack = fn(&[u8]) -> Vec<u8>;
    let packs: [(&str, Pack); 6] = [
        ("[]", |d| d.to_vec()),
        ("/LZWDecode", old::lzw),
        ("/ASCII85Decode", old::ascii85),
        ("/ASCIIHexDecode", old::hex),
        ("/RunLengthDecode", old::run_length),
        ("[/ASCII85Decode /LZWDecode]", |d| old::ascii85(&old::lzw(d))),
    ];
    for version in ["1.0", "1.1", "1.2", "1.3", "1.4", "1.5", "1.6", "1.7", "2.0"] {
        for (filter, pack) in packs {
            let what = format!("PDF {version} with {filter}");
            let bytes = old::file(version, filter, pack);
            let mut pdf = open(&bytes);
            let s = scene(&pdf, 0);
            let texts = ["Old report from 1994", "Second line here", "Third line here", "Times text"];
            assert_eq!(lines(&s), texts, "{what}");
            assert_eq!(s.pictures.len(), 2, "{what}");
            // Opening and saving alone changes nothing.
            let before = render(bytes, 0, (612.0, 792.0));
            assert_eq!(diff(&pdf, 0, &before, &shot(&pdf, 0), &[]), 0, "{what}");
            for (old, new) in [("1994", "2026"), ("Second", "Another"), ("Third", "Last"), ("Times", "Newer")] {
                replace(&mut pdf, 0, old, new);
            }
            let saved = open(&pdf.to_bytes().unwrap());
            let after = scene(&saved, 0);
            let texts = ["Old report from 2026", "Another line here", "Last line here", "Newer text"];
            assert_eq!(lines(&after), texts, "{what}");
            let quads = |s: &Scene| -> Vec<Quad> {
                (0..s.lines.len()).map(|line| s.quad(&Selection::Text { line, units: 0..s.lines[line].units.len() })).collect()
            };
            let changed = [quads(&s), quads(&after)].concat();
            assert_eq!(diff(&pdf, 0, &before, &shot(&saved, 0), &changed), 0, "{what}");
        }
    }
}

#[test]
fn filters_behind_references_are_read() {
    let mut pdf = open(&old::file("1.2", "/ASCII85Decode", old::ascii85));
    for id in [(5, 0), (6, 0)] {
        let mut s = pdf.doc.get_object(id).unwrap().as_stream().unwrap().clone();
        let name = pdf.add(lopdf::Object::Name(b"ASCII85Decode".to_vec()));
        s.dict.set("Filter", vec![name.into()]);
        pdf.set(id, s);
    }
    assert_eq!(lines(&scene(&pdf, 0)).len(), 4);
}

/// Editing writes the page anew. A part that cannot be read must not vanish.
#[test]
fn damaged_parts_of_a_page_do_not_get_lost() {
    let mut pdf = open(&old::file("1.2", "/LZWDecode", old::lzw));
    let mut s = pdf.doc.get_object((5, 0)).unwrap().as_stream().unwrap().clone();
    let middle = s.content.len() - 30;
    s.content[middle] ^= 0xff;
    s.content[middle + 1] ^= 0xff;
    pdf.set((5, 0), s);
    pdf.commit("damage");
    let s = scene(&pdf, 0);
    assert!(!s.complete && s.lines.is_empty() && s.pictures.len() == 1);
    let before = pdf.to_bytes().unwrap();
    let turn = Affine::rotate_deg(30.0);
    assert!(edit::transform(&mut pdf, &s, &Selection::Picture(0), &turn).is_err());
    assert!(edit::delete(&mut pdf, &s, &Selection::Picture(0)).is_err());
    pdf.rollback();
    assert_eq!(pdf.to_bytes().unwrap(), before);
}

/// The shape under a point, and what it consists of.
fn shape_at(s: &Scene, p: (f64, f64)) -> (Vec<usize>, Shape) {
    let Some(Selection::Drawing(all)) = s.hit(p, Granularity::Line, 1.0) else { panic!("no shape at {p:?}") };
    let shape = Shape::of(s, &all).unwrap();
    (all, shape)
}

/// Rows and columns that are dark, as first and last point from the lower left.
fn dark_area(pdf: &Pdf, page: usize) -> [f64; 4] {
    let i = shot(pdf, page);
    let w = i.size[0] as usize;
    let pixels = i.rgba.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[0] < 128);
    let mut out = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for (at, _) in pixels {
        let (x, y) = ((at % w) as f64 / SCALE, 300.0 - (at / w) as f64 / SCALE);
        out = [out[0].min(x), out[1].min(y - 1.0 / SCALE), out[2].max(x + 1.0 / SCALE), out[3].max(y)];
    }
    out
}

#[test]
fn stretched_shapes_keep_the_thickness_of_their_lines() {
    // Drawn in coordinates that are scaled and mirrored, as some programs do.
    let bytes = build(helvetica(), None, &["q 0.5 0 0 -0.5 0 300 cm 8 w 100 100 200 100 re S Q", "4 w 50 100 m 50 200 l S"]);
    let mut pdf = open(&bytes);
    let s = scene(&pdf, 0);
    let (all, shape) = shape_at(&s, (50.0, 220.0));
    assert_eq!((shape.width, shape.height, shape.thickness), (100.0, 50.0, Some(4.0)));
    edit::reshape(&mut pdf, &s, &all, &stretch(&shape.quad(), (2.0, 3.0), (0.0, 1.0)), &Style::default()).unwrap();
    assert_eq!(dark_area(&pdf, 0), [48.0, 98.0, 252.0, 252.0]);
    let after = shape_at(&scene(&pdf, 0), (50.0, 220.0)).1;
    assert!((after.width - 200.0).abs() < 1e-3 && (after.thickness.unwrap() - 4.0).abs() < 1e-3, "{after:?}");
    // A vertical line is as long as it is high.
    let s = scene(&pdf, 1);
    let (all, line) = shape_at(&s, (50.0, 150.0));
    assert_eq!((line.width, line.thickness), (100.0, Some(4.0)));
    let style = Style { thickness: Some(10.0), ..Style::default() };
    edit::reshape(&mut pdf, &s, &all, &stretch(&line.quad(), (1.5, 1.0), (0.0, 0.0)), &style).unwrap();
    let area = dark_area(&pdf, 1);
    assert_eq!((area[0], area[2], area[3] - area[1]), (45.0, 55.0, 150.0));
}

#[test]
fn shapes_change_with_their_clip_and_only_on_one_page() {
    // The form is shown on both pages. The lower half of its box is hidden.
    let page = "q 1 0 0 1 20 0 cm /Logo Do Q 20 20 m 60 20 l S";
    let bytes = build(helvetica(), Some("q 0 100 300 50 re W n 0.2 g 50 50 100 100 re f Q 0.9 g 0 0 9 9 re f"), &[page, page]);
    let mut pdf = open(&bytes);
    let (first, second) = (shot(&pdf, 0), shot(&pdf, 1));
    let s = scene(&pdf, 0);
    let (all, shape) = shape_at(&s, (100.0, 125.0));
    edit::reshape(&mut pdf, &s, &all, &Affine::translate(30.0, 60.0), &Style::default()).unwrap();
    let new = scene(&pdf, 0);
    let (a, b) = (s.drawings[all[0]].area, new.drawings[all[0]].area);
    assert!((b.x0 - a.x0 - 30.0).abs() < 1e-6 && (b.y0 - a.y0 - 60.0).abs() < 1e-6 && (b.y1 - a.y1 - 60.0).abs() < 1e-6, "{b:?}");
    let moved = shape.quad().map(|p| (p.0 + 30.0, p.1 + 60.0));
    assert_eq!(diff(&pdf, 0, &first, &shot(&pdf, 0), &[shape.quad(), moved]), 0);
    assert_eq!(diff(&pdf, 1, &second, &shot(&pdf, 1), &[]), 0);
    pdf.rollback();
    edit::delete(&mut pdf, &s, &Selection::Drawing(all)).unwrap();
    assert_eq!(scene(&pdf, 0).drawings.len(), s.drawings.len() - 1);
    assert_eq!(diff(&pdf, 0, &first, &shot(&pdf, 0), &[shape.quad()]), 0);
    assert!(diff(&pdf, 0, &first, &shot(&pdf, 0), &[]) > 0);
}

#[test]
fn round_shapes_can_be_turned_and_colored() {
    let circle = "0.5 g 200 150 m 200 177.6 177.6 200 150 200 c 122.4 200 100 177.6 100 150 c 100 122.4 122.4 100 150 100 c 177.6 100 200 122.4 200 150 c b 0 g 10 10 20 20 re f";
    let mut pdf = open(&build(helvetica(), None, &[circle]));
    let s = scene(&pdf, 0);
    let (all, shape) = shape_at(&s, (150.0, 150.0));
    assert!((shape.width - 100.0).abs() < 0.5 && (shape.height - 100.0).abs() < 0.5, "{shape:?}");
    // A corner of its frame is not a part of it.
    assert_eq!(s.hit((103.0, 103.0), Granularity::Line, 1.0), None);
    let before = shot(&pdf, 0);
    edit::reshape(&mut pdf, &s, &all, &Affine::rotate_deg(30.0).around((150.0, 150.0)), &Style::default()).unwrap();
    let turned = shape_at(&scene(&pdf, 0), (150.0, 150.0)).1;
    assert!((turned.width - 100.0).abs() < 0.5 && (turned.height - 100.0).abs() < 0.5, "{turned:?}");
    // Only the edges are smoothed differently.
    let inner = quad_of(&Affine::IDENTITY, 120.0, 120.0, 180.0, 180.0);
    let outer = diff(&pdf, 0, &before, &shot(&pdf, 0), &[]);
    assert!(outer < 600 && outer == diff(&pdf, 0, &before, &shot(&pdf, 0), &[inner]), "{outer}");
    pdf.rollback();
    let style = Style { fill: Some([1.0, 0.0, 0.0]), ..Style::default() };
    edit::reshape(&mut pdf, &s, &all, &Affine::IDENTITY, &style).unwrap();
    let new = scene(&pdf, 0);
    let looks: Vec<_> = new.drawings.iter().map(|d| d.paint.as_ref().unwrap()).map(|p| (p.fill, p.stroke)).collect();
    assert_eq!(looks, [(Some([1.0, 0.0, 0.0]), Some([0.0; 3])), (Some([0.0; 3]), None)]);
}

/// An edit that is taken back can have made a page. Its number is free again, and
/// whatever gets it next must not be taken for a page and left out.
#[test]
fn numbers_of_pages_that_were_taken_back_can_be_used_again() {
    let typed = |pages: usize| {
        let mut pdf = open(FORMS);
        let first = pdf.pages()[0];
        // As if text did not fit while typing, a few times.
        for objects in 0..pages {
            for _ in 0..objects {
                pdf.add(lopdf::Object::Null);
            }
            pdf.add_page(first, PageSize::Same);
            pdf.rollback();
        }
        let s = scene(&pdf, 0);
        edit::add_text(&mut pdf, &s, &edit::NewText::like(&s, (50.0, 60.0))).unwrap();
        pdf.commit("Add text");
        shot(&pdf, 0)
    };
    let right = typed(0);
    for pages in 1..10 {
        assert!(typed(pages).rgba == right.rgba, "after {pages} pages");
    }
}

/// Give all the text of a paragraph another font. Returns what to tell the user.
fn change_font(pdf: &mut Pdf, line: usize, family: &str) -> edit::Notes {
    use rusticpdf::flow::{Flow, paragraph};
    let s = scene(pdf, 0);
    let flow = Flow::whole(&s, &paragraph(&s, line));
    let mut format = edit::Format::default();
    format.font.set(None, family.into());
    let notes = edit::retype(pdf, &s, &flow, &flow.segments(&s), &format, None).unwrap().notes;
    assert!(pdf.commit("font"));
    notes
}

/// Regular and bold text of another font, of which every system has one.
fn serif(pdf: &mut Pdf) -> String {
    let all: Vec<&str> = pdf.fonts.families().collect();
    let found = ["Times New Roman", "Liberation Serif", "DejaVu Serif"].into_iter().find(|f| all.contains(f));
    found.expect("no serif font").into()
}

#[test]
fn a_new_font_stays_bold_and_is_saved() {
    let mut pdf = open(&build(standard_font("Helvetica-Bold"), None, &["BT /F 20 Tf 1 0 0 rg 20 200 Td (Bold red text) Tj ET"]));
    let family = serif(&mut pdf);
    let before = shot(&pdf, 0);
    assert_eq!(change_font(&mut pdf, 0, &family), edit::Notes::default());
    let saved = open(&pdf.to_bytes().unwrap());
    let s = scene(&saved, 0);
    assert_eq!(lines(&s), ["Bold red text"]);
    let run = s.run_of(0, &(0..1));
    let font = &s.fonts[run.font];
    assert!(font.style.bold && (font.name.contains("Serif") || font.name.contains("Times")), "{}", font.name);
    assert_eq!(run.color, Some([1.0, 0.0, 0.0]));
    assert!(diff(&saved, 0, &before, &shot(&saved, 0), &[]) > 100);
}

#[test]
fn words_the_new_font_cannot_draw_keep_theirs() {
    // A letter that the document has, but hardly any other font.
    let mut pdf = open(&build(helvetica(), None, &["BT /F 20 Tf 20 200 Td (Some \\225 text) Tj ET"]));
    let family = serif(&mut pdf);
    assert_eq!(change_font(&mut pdf, 0, &family).lacking, None);
    assert_eq!(lines(&scene(&pdf, 0)), ["Some \u{2022} text"]);

    let mut pdf = open(&build(standard_font("Symbol"), None, &["BT /F 20 Tf 20 200 Td (abc) Tj ET"]));
    let s = scene(&pdf, 0);
    let flow = rusticpdf::flow::Flow::whole(&s, &[0]);
    let mut format = edit::Format::default();
    format.font.set(None, family);
    edit::retype(&mut pdf, &s, &flow, &flow.segments(&s), &format, None).unwrap();
    assert!(!pdf.commit("font"), "symbols would become letters");
}

#[test]
fn columns_stay_apart_with_a_new_font() {
    let mut pdf = open(&build(helvetica(), None, &["BT /F 10 Tf 20 200 Td (Name ) Tj 40 0 Td (Value) Tj ET"]));
    let family = serif(&mut pdf);
    let gap = |pdf: &Pdf| {
        let s = scene(pdf, 0);
        let units = |text| match find(&s, text) {
            Selection::Text { line, units } => (s.lines[line].units[units.start].x0 + s.lines[line].frame.e, units.len(), line),
            _ => unreachable!(),
        };
        units("Value").0 - units("Name").0
    };
    let before = gap(&pdf);
    change_font(&mut pdf, 0, &family);
    assert!((gap(&pdf) - before).abs() < 4.0, "{before} {}", gap(&pdf));
}

#[test]
fn other_columns_stay_when_a_word_is_changed() {
    use rusticpdf::flow::Flow;
    // One text with wide gaps, as some programs write the rows of a table.
    let rows = "BT /F 10 Tf 12 TL 20 200 Td [(Low)-3000(27.30)-3000(38.36)] TJ T* [(High)-3000(47.30)-3000(65.00)] TJ ET";
    let bytes = build(helvetica(), None, &[rows]);
    let place = |pdf: &Pdf, text: &str| {
        let s = scene(pdf, 0);
        s.quad(&find(&s, text))[0]
    };
    let assert_same = |pdf: &Pdf, texts: &[&str], what: &str| {
        for text in texts {
            let (a, b) = (place(&open(&bytes), text), place(pdf, text));
            assert!((a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01, "{what:?}: {text} {a:?} {b:?}");
        }
    };
    let cases: [(&str, &[&str]); 6] = [
        ("Lowest\t27.30\t38.36", &["27.30", "38.36", "High", "65.00"]),
        ("Low \t27.30\t38.36", &["Low", "27.30", "38.36", "High"]),
        ("L\t127.30\t38.36", &["L", "38.36", "High"]),
        ("\t27.30\t38.36", &["27.30", "38.36", "High"]),
        ("Low\t\t38.36", &["Low", "38.36", "High"]),
        // Too long for the line, but the next one is another row.
        ("Low\t27.30\t38.361234567890123456789012345", &["Low", "27.30", "38.36", "High"]),
    ];
    for (new, same) in cases {
        let mut pdf = open(&bytes);
        let s = scene(&pdf, 0);
        let flow = Flow::of(&s, 0).with_columns(&s);
        let mut segments = flow.segments(&s);
        assert_eq!(segments[0].text, "Low\t27.30\t38.36");
        segments[0].text = new.into();
        edit::retype(&mut pdf, &s, &flow, &segments, &edit::Format::default(), None).unwrap();
        assert!(pdf.commit("text"));
        assert_same(&pdf, same, new);
    }
    let mut pdf = open(&bytes);
    let s = scene(&pdf, 0);
    edit::delete(&mut pdf, &s, &find(&s, "27.30")).unwrap();
    assert!(pdf.commit("delete"));
    assert!(!lines(&scene(&pdf, 0)).concat().contains("27.30"));
    assert_same(&pdf, &["Low", "38.36", "High"], "deleted");
}

#[test]
fn a_word_longer_than_a_line_stays_one_word() {
    use rusticpdf::flow::{Flow, change, joined, paragraph};
    let mut pdf = open(&build(helvetica(), None, &["BT /F 10 Tf 20 200 Td (Word) Tj ET"]));
    // It gets several lines, and fewer again when it is shorter.
    for (length, count) in [(120, 3), (60, 2), (20, 1)] {
        let long = "s".repeat(length);
        let s = scene(&pdf, 0);
        let flow = Flow::whole(&s, &paragraph(&s, 0));
        let mut segments = flow.segments(&s);
        change(&mut segments, &long);
        edit::retype(&mut pdf, &s, &flow, &segments, &edit::Format::default(), None).unwrap();
        assert!(pdf.commit("text"));
        let s = scene(&pdf, 0);
        assert_eq!(s.lines.len(), count, "{:?}", lines(&s));
        assert!(s.lines.iter().all(|l| l.quad()[1].0 < 281.0), "{:?}", lines(&s));
        let flow = Flow::whole(&s, &paragraph(&s, 0));
        assert_eq!(joined(&flow.segments(&s)), long);
    }
}

/// A line of its own: where it starts, what the content has in front, and the text.
type Placed<'a> = (f64, f64, &'a str, &'a str);

fn placed(texts: &[Placed]) -> Vec<u8> {
    let line = |(x, y, front, text): &Placed| format!("q {front} BT /F 10 Tf {x} {y} Td ({text}) Tj ET Q\n");
    build(helvetica(), None, &[&texts.iter().map(line).collect::<String>()])
}

#[test]
fn lines_are_one_text_if_nothing_sets_them_apart() {
    use rusticpdf::flow::{BREAK, Flow, joined, paragraph};
    const RED: &str = "1 0 0 rg";
    let long = "Some text that was wrapped at the edge of a column";
    // The text the first line belongs to, with "|" for lines that end on purpose.
    let cases: [(&str, &[Placed], &str); 12] = [
        ("wrapped", &[(20.0, 260.0, "", long), (20.0, 248.0, "", "that is not very wide")], &format!("{long} that is not very wide")),
        ("far apart, but unfinished", &[(20.0, 260.0, "", long), (20.0, 238.0, "", "Berlin is not in")], &format!("{long} Berlin is not in")),
        (
            "an early end",
            &[(20.0, 260.0, "", long), (20.0, 248.0, "", "that is not very wide"), (20.0, 236.0, "", "Another line")],
            &format!("{long} that is not very wide|Another line"),
        ),
        (
            "a little early",
            &[(20.0, 260.0, "", "Some text that was wrapped far"), (20.0, 248.0, "", "too early, as there was room for more words")],
            "Some text that was wrapped far too early, as there was room for more words",
        ),
        ("short", &[(20.0, 260.0, "", "Apples"), (20.0, 248.0, "", "Oranges"), (20.0, 236.0, "", "Kiwis")], "Apples|Oranges|Kiwis"),
        ("a larger gap", &[(20.0, 260.0, "", "Apples"), (20.0, 248.0, "", "Oranges"), (20.0, 235.0, "", "Kiwis")], "Apples|Oranges"),
        ("another edge", &[(20.0, 260.0, "", "Apples"), (20.0, 248.0, "", "Oranges"), (23.0, 236.0, "", "Kiwis")], "Apples|Oranges"),
        ("another color", &[(20.0, 260.0, "", "Apples"), (20.0, 248.0, "", "Oranges"), (20.0, 236.0, RED, "Kiwis")], "Apples|Oranges"),
        ("a box", &[(20.0, 260.0, "/EdBox1_15000 MP", "Apples"), (20.0, 248.0, "/EdBox1_15000 MP", "and some other fruit")], "Apples and some other fruit"),
        ("two boxes", &[(20.0, 260.0, "/EdBox1_15000 MP", "Apples"), (20.0, 248.0, "/EdBox2_15000 MP", "Oranges")], "Apples"),
        ("full, but not of the box", &[(20.0, 260.0, "/EdBox1_24000 MP", long), (20.0, 248.0, RED, "that is not very wide")], long),
        ("one word", &[(20.0, 260.0, "", "Donau"), (23.0, 248.0, "/EdWord MP", "dampfschifffahrt is one word")], "Donaudampfschifffahrt is one word"),
    ];
    for (what, texts, wanted) in cases {
        let s = scene(&open(&placed(texts)), 0);
        let flow = Flow::whole(&s, &paragraph(&s, 0));
        assert_eq!(joined(&flow.segments(&s)).replace(BREAK, "|"), wanted, "{what}");
    }
}

#[test]
fn a_mail_address_in_a_table_is_one_word_in_its_own_cell() {
    use rusticpdf::flow::{Flow, change, joined, paragraph};
    let rows = [
        (20.0, 260.0, "", "1"), (50.0, 260.0, "", "JANE.DOE@EXAMP"), (190.0, 260.0, "", "Sales"),
        (50.0, 248.0, "", "LE.COM"),
        (20.0, 232.0, "", "2"), (50.0, 232.0, "", "JOHN.DOE@EXA.COM"), (190.0, 232.0, "", "Sales"),
        (20.0, 216.0, "", "3"), (50.0, 216.0, "", "JACK.DOE@EXA.COM"), (190.0, 216.0, "", "Sales"),
    ];
    let mut pdf = open(&placed(&rows));
    let s = scene(&pdf, 0);
    let at = |s: &Scene, text: &str| lines(s).iter().position(|l| l.trim() == text).unwrap_or_else(|| panic!("{text}: {:?}", lines(s)));
    for text in ["JOHN.DOE@EXA.COM", "JACK.DOE@EXA.COM"] {
        assert_eq!(paragraph(&s, at(&s, text)), [at(&s, text)]);
    }
    let first = at(&s, "JANE.DOE@EXAMP");
    assert_eq!(paragraph(&s, first), [first, at(&s, "LE.COM")]);
    assert_eq!(paragraph(&s, at(&s, "LE.COM")), [first, at(&s, "LE.COM")]);
    // What is typed pushes the rest into the second line, and nothing is on top of it.
    let flow = Flow::whole(&s, &paragraph(&s, first));
    let mut segments = flow.segments(&s);
    assert_eq!(joined(&segments), "JANE.DOE@EXAMPLE.COM");
    change(&mut segments, "JANE.DOE@EXAMPPPPPLE.COM");
    edit::retype(&mut pdf, &s, &flow, &segments, &edit::Format::default(), None).unwrap();
    assert!(pdf.commit("text"));
    let s = scene(&pdf, 0);
    let own: Vec<String> = s.paragraph(s.lines.iter().position(|l| (l.frame.e - 50.0).abs() < 0.1 && l.frame.f > 259.0).unwrap())
        .into_iter().map(|l| lines(&s)[l].clone()).collect();
    assert_eq!((own.len(), &own.concat()[..]), (2, "JANE.DOE@EXAMPPPPPLE.COM"));
    assert_eq!(s.lines.len(), rows.len());
}

#[test]
fn every_cell_of_a_table_is_a_text_of_its_own() {
    use rusticpdf::flow::{BREAK, Flow, joined, paragraph};
    // The rows begin where the first column has text. Their distance says nothing.
    let rows = [
        (20.0, 275.0, "", "No."), (50.0, 275.0, "", "Task"), (190.0, 275.0, "", "Team"),
        (20.0, 260.0, "", "1"), (50.0, 260.0, "", "Water all the plants"), (190.0, 260.0, "", "House and"),
        (50.0, 247.0, "", "in the garden"), (190.0, 247.0, "", "garden"),
        (20.0, 232.0, "", "2"), (50.0, 232.0, "", "Clean the windows of"), (190.0, 232.0, "", "House"),
        (50.0, 219.0, "", "the kitchen"),
        (20.0, 204.0, "", "3"), (50.0, 204.0, "", "Paint the long fence"), (190.0, 204.0, "", "Garden"),
        (20.0, 189.0, "", "4"), (50.0, 189.0, "", "Repair the old bench"), (190.0, 189.0, "", "Garden"),
    ];
    let s = scene(&open(&placed(&rows)), 0);
    let wanted = [
        ("Task", "Task"), ("Water", "Water all the plants in the garden"), ("in the garden", "Water all the plants in the garden"),
        ("House and", "House and garden"), ("Clean", "Clean the windows of the kitchen"), ("the kitchen", "Clean the windows of the kitchen"),
        ("Paint", "Paint the long fence"), ("Repair", "Repair the old bench"),
    ];
    for (start, text) in wanted {
        let line = lines(&s).iter().position(|l| l.starts_with(start)).unwrap();
        let flow = Flow::whole(&s, &paragraph(&s, line));
        assert_eq!(joined(&flow.segments(&s)).replace(BREAK, "|"), text, "{start}");
    }
}

#[test]
fn text_may_get_as_wide_as_what_is_around_it_allows() {
    use rusticpdf::flow::Flow;
    let long = "Some text that was wrapped at the edge of a column";
    let wide = "This text goes much farther to the right than all others do, up to here";
    let right = |line: usize, texts: &[Placed]| scene(&open(&placed(texts)), 0).lines[line].quad()[1].0;
    let below = |text| [(20.0, 260.0, "", "Name"), (20.0, 248.0, "", text)];
    let far_below = [(20.0, 260.0, "", "Name"), (20.0, 160.0, "", long)];
    let on_scan = [(20.0, 260.0, "", long), (20.0, 248.0, "", "that is not very wide"), (20.0, 236.0, "3 Tr", "in the picture")];
    // The page is 300 wide.
    let cases: [(&str, &[Placed], f64); 8] = [
        ("the same margin as on the left", &[(20.0, 260.0, "", "Name")], 280.0),
        ("like the other text", &far_below, right(1, &far_below)),
        ("some letters always fit", &[(250.0, 260.0, "", "Name")], 300.0),
        ("what is there already fits", &[(20.0, 260.0, "", wide)], right(0, &[(20.0, 260.0, "", wide)])),
        ("also below", &below(wide), right(1, &below(wide))),
        ("up to the next column", &[(20.0, 260.0, "", "Name"), (120.0, 260.0, "", "Price")], 114.0),
        ("into a column that is too close", &[(20.0, 260.0, "", "1"), (44.0, 260.0, "", "Name")], 280.0),
        ("the page if a picture shows the text", &on_scan, 282.0),
    ];
    for (what, texts, wanted) in cases {
        let s = scene(&open(&placed(texts)), 0);
        let limit = s.lines[0].frame.e + Flow::of(&s, 0).sides().1;
        assert!((limit - wanted).abs() < 0.01, "{what}: {limit} instead of {wanted}");
    }
}

#[test]
fn added_lines_start_and_look_like_the_others() {
    use rusticpdf::{flow::word_ranges, scene::Line};
    let text = "that was wrapped at the edge of the whole column";
    // Where the added line starts.
    let cases: [(&str, &[Placed], f64); 3] = [
        ("an indent is only for the first line", &[(35.0, 260.0, "", "Some text"), (20.0, 248.0, "/EdBreak1 MP", text)], 20.0),
        ("below the text of an item", &[(20.0, 260.0, "", "1. Name")], 31.12),
        ("two equally long lines are not stretched", &[(20.0, 260.0, "", text), (20.0, 248.0, "", text)], 20.0),
    ];
    for (what, texts, wanted) in cases {
        let mut pdf = open(&placed(texts));
        lengthen(&mut pdf, 0, &MORE.repeat(2));
        assert!(pdf.commit("text"));
        let s = scene(&pdf, 0);
        assert!(s.lines.len() > texts.len() + 1, "{what}: {:?}", lines(&s));
        let last = &s.lines[s.lines.len() - 1];
        assert!((last.quad()[0].0 - wanted).abs() < 0.01, "{what}: {:?} instead of {wanted}", last.quad()[0]);
        let gaps = |l: &Line| word_ranges(l).windows(2).map(|w| l.units[w[1].start].x0 - l.units[w[0].end - 1].x1).collect::<Vec<_>>();
        assert!(s.lines.iter().flat_map(gaps).all(|gap| (gap - 2.78).abs() < 0.01), "{what}: a line is stretched");
    }
}

#[test]
fn stretched_letters_have_a_height_and_a_width() {
    use rusticpdf::flow::{Flow, paragraph};
    let content = "BT /F 12 Tf 1.5 0 0 1 20 200 Tm (Wide letters in a box) Tj ET";
    let mut pdf = open(&build(helvetica(), None, &[content]));
    let s = scene(&pdf, 0);
    let run = &s.runs[0];
    assert_eq!((run.scale(), run.visible_size(), run.em_along_line()), (1.5, 12.0, 18.0));
    assert_eq!(s.lines[0].size, 12.0);
    // The width of a box is saved in parts of the font size, and has to come back the same.
    let flow = Flow::whole(&s, &paragraph(&s, 0));
    let format = edit::Format { sides: Some((0.0, 90.0)), ..edit::Format::default() };
    edit::retype(&mut pdf, &s, &flow, &flow.segments(&s), &format, None).unwrap();
    assert!(pdf.commit("box"));
    let now = scene(&pdf, 0);
    assert!(now.lines.len() > 1, "{:?}", lines(&now));
    let text_box = now.text_box(0).unwrap();
    assert!((text_box.width - 5.0).abs() < 1e-9 && (now.box_width(0).unwrap() - 90.0).abs() < 0.01, "{text_box:?}");
}

#[test]
fn spacing_that_is_taken_back_behind_every_letter_does_not_count() {
    use rusticpdf::flow::Flow;
    // The spacing is four times as wide as the letters are high. The second text needs it.
    let spaced = "BT /F 10 Tf 40 Tc -40 Tw 20 200 Td [(H)4000(i)4000(g)4000(h)4000( g)4000(o)-3000(4)4000(2)] TJ 0 -20 Td (AB) Tj ET";
    let plain = "BT /F 10 Tf 20 200 Td [(High go)-7000(42)] TJ 0 -20 Td [(A)-4000(B)] TJ ET";
    let edited = |content: &str| {
        let mut pdf = open(&build(helvetica(), None, &[content]));
        let s = scene(&pdf, 0);
        let end = s.quad(&find(&s, "42"))[1].0;
        let flow = Flow::of(&s, 0).with_columns(&s);
        let mut segments = flow.segments(&s);
        assert_eq!(segments[0].text, "High go\t42");
        segments[0].text = "Higher goes\t421".into();
        edit::retype(&mut pdf, &s, &flow, &segments, &edit::Format::default(), None).unwrap();
        assert!(pdf.commit("text"));
        let now = scene(&pdf, 0);
        let ends = ["Higher", "goes", "421", "A", "B"].map(|t| now.quad(&find(&now, t))[1].0);
        (end, ends, shot(&pdf, 0), pdf)
    };
    let ((end, ends, image, pdf), (wanted, all_wanted, same, _)) = (edited(spaced), edited(plain));
    assert!((end - wanted).abs() < 0.01, "{end}, not {wanted}");
    assert!(ends.iter().zip(all_wanted).all(|(a, b)| (a - b).abs() < 0.01), "{ends:?}, not {all_wanted:?}");
    assert_eq!(diff(&pdf, 0, &image, &same, &[]), 0);
}

#[test]
fn a_password_protects_the_saved_file() {
    let path = std::env::temp_dir().join(format!("rusticpdf-password-{}.pdf", std::process::id()));
    let mut pdf = open(CHROME);
    let text = lines(&scene(&pdf, 0));
    let before = shot(&pdf, 0);
    pdf.set_password(Some("Größe 5".into()));
    assert!(pdf.is_dirty());
    pdf.save(&path, &ENGINE).unwrap();
    assert!(!pdf.is_dirty());

    let bytes = std::fs::read(&path).unwrap();
    for wrong in [None, Some("wrong")] {
        let Err(e) = Pdf::open_protected(&bytes, wrong, &ENGINE) else { panic!("{wrong:?} opens it") };
        assert!(e.is::<PasswordNeeded>(), "{e:#}");
    }
    let mut again = Pdf::open_protected(&bytes, Some("Größe 5"), &ENGINE).unwrap();
    assert!(again.has_password() && !again.is_dirty() && !again.was_restricted);
    assert_eq!(lines(&scene(&again, 0)), text);
    assert_eq!(diff(&again, 0, &before, &shot(&again, 0), &[]), 0);

    // Without it, everybody can open the file again.
    again.set_password(None);
    assert!(again.is_dirty());
    again.save(&path, &ENGINE).unwrap();
    let plain = open(&std::fs::read(&path).unwrap());
    std::fs::remove_file(&path).unwrap();
    assert!(!plain.has_password());
    assert_eq!(lines(&scene(&plain, 0)), text);
}

// ---- the size of saved files ---------------------------------------------

/// A name for a file that only this test uses.
fn own_file(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("rusticpdf-{name}-{}.pdf", std::process::id()))
}

#[test]
fn small_objects_stay_packed_when_saved() {
    use lopdf::{Document, Object, dictionary};
    // Links to the same page, as in a list of contents.
    let mut doc = Document::load_mem(&build(helvetica(), None, &["BT /F 12 Tf 20 200 Td (Contents) Tj ET"])).unwrap();
    let page = *doc.get_pages().values().next().unwrap();
    let link = |i: i64| dictionary! {
        "Type" => "Annot", "Subtype" => "Link", "Rect" => vec![10.into(), i.into(), 200.into(), (i + 1).into()],
        "Dest" => vec![page.into(), "XYZ".into(), 0.into(), i.into(), 0.into()],
    };
    let links: Vec<Object> = (0..2000).map(|i| doc.add_object(link(i)).into()).collect();
    doc.get_object_mut(page).unwrap().as_dict_mut().unwrap().set("Annots", links);
    let mut packed = vec![];
    doc.save_modern(&mut packed).unwrap();

    let path = own_file("packed");
    let mut pdf = open(&packed);
    pdf.save(&path, &ENGINE).unwrap();
    let saved = std::fs::read(&path).unwrap();
    assert!(saved.len() < packed.len() * 11 / 10, "{} instead of {} bytes", saved.len(), packed.len());
    let again = open(&saved);
    assert_eq!(lines(&scene(&again, 0)), ["Contents"]);
    assert_eq!(again.page_dict(again.pages()[0]).get(b"Annots").unwrap().as_array().unwrap().len(), 2000);
    // With a password, too, everything is still there.
    pdf.set_password(Some("secret".into()));
    pdf.save(&path, &ENGINE).unwrap();
    let again = Pdf::open_protected(&std::fs::read(&path).unwrap(), Some("secret"), &ENGINE).unwrap();
    assert_eq!(again.page_dict(again.pages()[0]).get(b"Annots").unwrap().as_array().unwrap().len(), 2000);
    std::fs::remove_file(&path).unwrap();
}

/// A photo with fine details, as a JPEG file.
fn photo(width: u32, height: u32) -> NewPicture {
    let pixel = |x: u32, y: u32| image::Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, (x * 7 + y * 13 + x * y % 31) as u8]);
    let image = image::RgbImage::from_fn(width, height, pixel);
    let mut file = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 92).encode_image(&image).unwrap();
    NewPicture::read(file).unwrap()
}

/// The widths of all pictures in a file.
fn widths(pdf: &Pdf) -> Vec<i64> {
    let is_picture = |d: &lopdf::Dictionary| d.get(b"Subtype").is_ok_and(|s| s.as_name().is_ok_and(|n| n == b"Image"));
    let pictures = pdf.doc.objects.values().filter_map(|o| o.as_stream().ok()).filter(|s| is_picture(&s.dict));
    let mut out: Vec<i64> = pictures.map(|s| s.dict.get(b"Width").unwrap().as_i64().unwrap()).collect();
    out.sort_unstable();
    out
}

#[test]
fn pictures_are_only_smaller_in_the_saved_file() {
    let path = own_file("smaller");
    let mut pdf = open(&build(helvetica(), None, &["BT /F 12 Tf 20 20 Td (Caption) Tj ET"]));
    let s = scene(&pdf, 0);
    // Four inches wide, so 300 dpi.
    edit::add_picture(&mut pdf, &s, photo(1200, 800), (6.0, 6.0), (288.0, 192.0)).unwrap();
    pdf.commit("Picture");
    let known = shrink::candidates(&pdf, &ENGINE.std_widths);
    let now = shrink::Packing::of(&known).unwrap();
    assert!((now.sharpness - 300.0).abs() < 1.0 && now.quality.unwrap().abs_diff(92) <= 1, "{now:?}");

    pdf.save(&path, &ENGINE).unwrap();
    let original = std::fs::read(&path).unwrap();
    assert_eq!((widths(&open(&original)), pdf.packed_size()), (vec![1200], None));
    let mut last = original.len();
    for (quality, width) in [(Quality::HIGHEST, 880), (Quality::MEDIUM, 600), (Quality::SMALL, 400)] {
        pdf.set_quality(quality, Default::default());
        pdf.save(&path, &ENGINE).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let saved = open(&bytes);
        assert_eq!(widths(&saved), [width], "{quality:?}");
        assert!(bytes.len() < last, "{quality:?}: {} instead of {last}", bytes.len());
        assert_eq!(pdf.packed_size().unwrap().0, bytes.len());
        assert_eq!(widths(&pdf), [1200], "the open file keeps the original");
        assert_eq!(lines(&scene(&saved, 0)), ["Caption"]);
        // About the same picture in the same place.
        let (a, b) = (shot(&pdf, 0), shot(&saved, 0));
        let far = a.rgba.iter().zip(&b.rgba).filter(|(a, b)| a.abs_diff(**b) > 60).count();
        assert!(far * 50 < a.rgba.len(), "{quality:?}: {far} of {}", a.rgba.len());
        last = bytes.len();
    }

    // The next one that is added gets smaller, too, without choosing it again.
    let s = scene(&pdf, 0);
    edit::add_picture(&mut pdf, &s, photo(1000, 500), (6.0, 200.0), (144.0, 72.0)).unwrap();
    pdf.commit("Picture");
    pdf.save(&path, &ENGINE).unwrap();
    assert_eq!(widths(&Pdf::open_path(&path, &ENGINE).unwrap()), [200, 400]);
    pdf.set_quality(Quality::Original, Default::default());
    pdf.save(&path, &ENGINE).unwrap();
    assert_eq!(widths(&Pdf::open_path(&path, &ENGINE).unwrap()), [1000, 1200]);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn gray_pictures_look_the_same_when_they_get_smaller() {
    let path = own_file("gray");
    let mut pdf = open(&build(helvetica(), None, &["BT /F 12 Tf 20 20 Td (Caption) Tj ET"]));
    let image = image::GrayImage::from_fn(1200, 800, |x, y| image::Luma([(x / 5) as u8 ^ ((y * 3 + x * y % 13) as u8 / 16)]));
    let mut file = vec![];
    let color = image::ExtendedColorType::L8;
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 95).encode(&image, 1200, 800, color).unwrap();
    let s = scene(&pdf, 0);
    edit::add_picture(&mut pdf, &s, NewPicture::read(file).unwrap(), (6.0, 6.0), (288.0, 192.0)).unwrap();
    pdf.commit("Picture");
    pdf.set_quality(Quality::MEDIUM, Default::default());
    pdf.save(&path, &ENGINE).unwrap();
    let saved = Pdf::open_path(&path, &ENGINE).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(widths(&saved), [600]);
    let (a, b) = (shot(&pdf, 0), shot(&saved, 0));
    let far = a.rgba.iter().zip(&b.rgba).filter(|(a, b)| a.abs_diff(**b) > 40).count();
    assert!(far * 50 < a.rgba.len(), "{far} of {}", a.rgba.len());
}

#[test]
fn transparent_pictures_keep_their_edges_when_they_get_smaller() {
    let path = own_file("transparent");
    let mut pdf = open(&build(helvetica(), None, &["0 0.5 0 rg 0 0 300 300 re f"]));
    // A red disc without anything around it.
    let inside = |x: u32, y: u32| (x as f64 - 600.0).hypot(y as f64 - 600.0) < 500.0;
    let pixel = |x, y| image::Rgba([200 + (x * y % 50) as u8, (x % 40) as u8, 0, if inside(x, y) { 255 } else { 0 }]);
    let file = std::env::temp_dir().join(format!("rusticpdf-disc-{}.png", std::process::id()));
    image::RgbaImage::from_fn(1200, 1200, pixel).save(&file).unwrap();
    let picture = NewPicture::read(std::fs::read(&file).unwrap()).unwrap();
    std::fs::remove_file(&file).unwrap();
    let s = scene(&pdf, 0);
    edit::add_picture(&mut pdf, &s, picture, (0.0, 0.0), (288.0, 288.0)).unwrap();
    pdf.commit("Picture");
    pdf.set_quality(Quality::MEDIUM, Default::default());
    pdf.save(&path, &ENGINE).unwrap();
    let saved = Pdf::open_path(&path, &ENGINE).unwrap();
    std::fs::remove_file(&path).unwrap();
    // The mask is hardly smaller with fewer pixels, so it may stay as it is.
    assert_eq!(widths(&saved)[0], 600);
    let image = shot(&saved, 0);
    let color = |x: f64, y: f64| {
        let scale = f64::from(image.size[0]) / 300.0;
        let at = ((y * scale) as usize * image.size[0] as usize + (x * scale) as usize) * 4;
        [image.rgba[at], image.rgba[at + 1], image.rgba[at + 2]]
    };
    let (middle, corner) = (color(144.0, 144.0), color(8.0, 8.0));
    assert!(middle[0] > 170 && middle[1] < 80, "{middle:?}");
    assert!(corner[0] < 20 && corner[1].abs_diff(128) < 5, "{corner:?}");
}

#[test]
fn a_mask_is_sharp_enough_for_the_largest_picture_that_uses_it() {
    use lopdf::{Object, Stream, dictionary};
    // 800 and 100 pixels per inch.
    let content = "q 36 0 0 36 0 0 cm /Small Do Q q 288 0 0 288 6 6 cm /Large Do Q";
    let mut doc = lopdf::Document::load_mem(&build(helvetica(), None, &[content])).unwrap();
    let image = |space: &str, bytes: usize| {
        let dict = dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 400, "Height" => 400, "BitsPerComponent" => 8, "ColorSpace" => space,
        };
        Stream::new(dict, (0..400 * 400 * bytes).map(|i| (i * i / 7) as u8).collect())
    };
    let mask = doc.add_object(image("DeviceGray", 1));
    let mut all = dictionary! {};
    for name in ["Small", "Large"] {
        let mut picture = image("DeviceRGB", 3);
        picture.dict.set("SMask", mask);
        all.set(name, doc.add_object(picture));
    }
    for o in doc.objects.values_mut() {
        if let Object::Dictionary(d) = o
            && d.has(b"Font")
        {
            d.set("XObject", all.clone());
        }
    }
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();
    let pdf = open(&bytes);
    // The pictures come in any order.
    for _ in 0..20 {
        let found = shrink::candidates(&pdf, &ENGINE.std_widths);
        let width = |c: &shrink::Candidate| {
            c.smaller(Quality::MEDIUM).map_or(400, |s| s.dict.get(b"Width").unwrap().as_i64().unwrap())
        };
        let mut all: Vec<(bool, i64)> = found.iter().map(|c| (c.id == mask, width(c))).collect();
        all.sort_unstable();
        assert_eq!(all, [(false, 75), (false, 400), (true, 400)], "the large picture needs all pixels of the mask");
    }
}

// ---- blacking out --------------------------------------------------------

/// Everything in a saved file that could tell what was there: strings, names
/// and the unpacked streams.
fn everything_in(bytes: &[u8]) -> Vec<u8> {
    fn collect(o: &lopdf::Object, out: &mut Vec<u8>) {
        match o {
            lopdf::Object::String(s, _) | lopdf::Object::Name(s) => out.extend(s),
            lopdf::Object::Array(all) => all.iter().for_each(|o| collect(o, out)),
            lopdf::Object::Dictionary(d) => d.iter().for_each(|(_, o)| collect(o, out)),
            lopdf::Object::Stream(s) => s.dict.iter().for_each(|(_, o)| collect(o, out)),
            _ => {}
        }
        out.push(b'\n');
    }
    let doc = lopdf::Document::load_mem(bytes).unwrap();
    let mut out = vec![];
    for o in doc.objects.values() {
        collect(o, &mut out);
        out.extend(doc.stream_data(o).unwrap_or_default());
    }
    out
}

fn has(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

/// Black out an area, given in page space of an upright page that is 300 high.
fn black_out(pdf: &mut Pdf, [x0, y0, x1, y1]: [f64; 4]) -> edit::Redacted {
    let s = scene(pdf, 0);
    let done = edit::redact(pdf, &s, ((x0, 300.0 - y0), (x1, 300.0 - y1)), &ENGINE).unwrap();
    pdf.commit("Black out");
    done
}

const NOT_A_PICTURE: edit::Redacted = edit::Redacted { is_picture: false, is_mentioned: false };

/// Brightness of a point in page space of an upright page that is 300 high.
fn brightness(image: &Image, x: f64, y: f64) -> u8 {
    let at = ((300.0 - y) * SCALE) as usize * image.size[0] as usize + (x * SCALE) as usize;
    image.rgba[at * 4]
}

#[test]
fn blacked_out_text_is_gone_from_the_file() {
    // In a word, in every way to show text, hidden, and repeated in a mark.
    let page = "BT /F 10 Tf 12 TL 20 200 Td (Open SECRET open) Tj (after) ' [(Kept) -300 (SECRET)] TJ 1 2 (SECRET words) \" ET \
        BT 3 Tr /F 10 Tf 60 200 Td (SECRET) Tj ET q 0 0 5 5 re W n BT /F 10 Tf 60 176 Td (SECRET) Tj ET Q \
        /Span <</ActualText (SECRET) /MCID 3>> BDC BT 0 Tr /F 10 Tf 20 100 Td (Below) Tj ET EMC";
    let mut pdf = open(&build(helvetica(), None, &[page]));
    let before = shot(&pdf, 0);
    let size = 10.0;
    let secret = |x: f64, y: f64, length: f64| [x, y - 1.0, x + length, y + 0.7 * size];
    // "Open " is 27.8 wide, "SECRET" is 40.6.
    assert_eq!(black_out(&mut pdf, secret(48.0, 200.0, 40.0)), NOT_A_PICTURE);
    let s = scene(&pdf, 0);
    assert_eq!(lines(&s)[0].replace(' ', ""), "Openopen");
    black_out(&mut pdf, secret(65.0, 188.0, 45.0));
    black_out(&mut pdf, secret(18.0, 176.0, 100.0));
    let bytes = pdf.to_bytes().unwrap();
    let all = everything_in(&bytes);
    assert!(!has(&all, "SECRET"), "{}", String::from_utf8_lossy(&all));
    assert!(has(&all, "MCID"), "the page is still linked to its structure");
    let saved = open(&bytes);
    // What was not covered is still text, in the same place.
    let after = shot(&saved, 0);
    let covered = [secret(48.0, 200.0, 40.0), secret(65.0, 188.0, 45.0), secret(18.0, 176.0, 100.0)];
    let covered = covered.map(|[x0, y0, x1, y1]| quad_of(&Affine::IDENTITY, x0 - 3.0, y0 - 3.0, x1 + 3.0, y1 + 3.0));
    assert_eq!(diff(&saved, 0, &before, &after, &covered), 0);
    assert!(brightness(&after, 60.0, 203.0) < 10);
    assert_eq!(lines(&scene(&saved, 0)).concat().replace(' ', ""), "OpenopenafterKeptBelow");
    // Undo brings it back until the file is closed.
    for _ in 0..3 {
        pdf.undo();
    }
    assert!(has(&everything_in(&pdf.to_bytes().unwrap()), "SECRET"));
}

#[test]
fn text_in_a_form_is_only_blacked_out_where_it_is_covered() {
    let page = "q 1 0 0 1 20 0 cm /Logo Do Q q 1 0 0 1 20 100 cm /Logo Do Q";
    let bytes = build(helvetica(), Some("BT /F 20 Tf 10 100 Td (Company) Tj ET"), &[page, page]);
    let mut pdf = open(&bytes);
    assert_eq!(black_out(&mut pdf, [25.0, 95.0, 150.0, 118.0]), NOT_A_PICTURE);
    let saved = open(&pdf.to_bytes().unwrap());
    assert_eq!(lines(&scene(&saved, 0)), ["Company"], "the other place on the page");
    assert_eq!(lines(&scene(&saved, 1)).len(), 2);
    black_out(&mut pdf, [25.0, 195.0, 150.0, 218.0]);
    pdf.delete_pages(&HashSet::from([pdf.pages()[1]])).unwrap();
    assert!(!has(&everything_in(&pdf.to_bytes().unwrap()), "Company"), "the form from before is not in the file");
}

#[test]
fn pixels_of_pictures_are_blacked_out() {
    use lopdf::{Object, Stream, dictionary};
    // The file has just a red picture with a transparency of its own.
    let mut doc = lopdf::Document::load_mem(&build(helvetica(), None, &["q 200 0 0 200 50 50 cm /Im Do Q"])).unwrap();
    let image = |space: &str, data: Vec<u8>| {
        let dict = dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 20, "Height" => 20, "BitsPerComponent" => 8, "ColorSpace" => space,
        };
        Stream::new(dict, data)
    };
    let alpha = doc.add_object(image("DeviceGray", vec![200; 400]));
    let mut picture = image("DeviceRGB", [250, 20, 30].repeat(400));
    picture.dict.set("SMask", alpha);
    let picture = doc.add_object(picture);
    for o in doc.objects.values_mut() {
        if let Object::Dictionary(d) = o
            && d.has(b"Font")
        {
            d.set("XObject", dictionary! { "Im" => picture });
        }
    }
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();
    let mut pdf = open(&bytes);
    let before = shot(&pdf, 0);
    assert_eq!(black_out(&mut pdf, [100.0, 100.0, 150.0, 150.0]), NOT_A_PICTURE);
    let mut saved = open(&pdf.to_bytes().unwrap());
    let s = scene(&saved, 0);
    assert_eq!((s.pictures.len(), s.drawings.len()), (1, 1));
    // Without the black box on top, the pixels are gone as well.
    edit::delete(&mut saved, &s, &Selection::Drawing(vec![0])).unwrap();
    let after = shot(&saved, 0);
    assert!(brightness(&after, 125.0, 125.0) < 10, "it is not even transparent there");
    let around = quad_of(&Affine::IDENTITY, 88.0, 88.0, 162.0, 162.0);
    assert_eq!(diff(&saved, 0, &before, &after, &[around]), 0);
    let red = |d: Vec<u8>| d.as_chunks::<3>().0.iter().filter(|p| **p == [250, 20, 30]).count();
    let most = saved.doc.objects.values().filter_map(|o| saved.doc.stream_data(o)).map(red).max();
    assert!(most.unwrap() < 400, "the whole picture is still in the file");
}

#[test]
fn shapes_are_removed_or_the_page_becomes_a_picture() {
    let wave: String = (1..40).map(|i| format!("{} {} l ", 20 + 6 * i, 100 + 30 * (i % 2))).collect();
    let page = format!("1 0 0 RG 40 200 20 20 re S 20 260 m 280 260 l S 20 100 m {wave} S BT /F 10 Tf 20 20 Td (SECRET) Tj ET");
    let mut pdf = open(&build(helvetica(), None, &[&page]));
    // The box is gone, and the line goes on below the black.
    assert_eq!(black_out(&mut pdf, [30.0, 190.0, 70.0, 270.0]), NOT_A_PICTURE);
    assert_eq!(scene(&pdf, 0).drawings.len(), 3);
    // A part of a drawing cannot be taken out.
    let before = shot(&pdf, 0);
    let done = black_out(&mut pdf, [100.0, 90.0, 150.0, 140.0]);
    assert!(done.is_picture);
    let bytes = pdf.to_bytes().unwrap();
    let saved = open(&bytes);
    let s = scene(&saved, 0);
    assert_eq!((s.runs.len(), s.drawings.len(), s.pictures.len()), (0, 0, 1));
    assert!(!has(&everything_in(&bytes), "SECRET"));
    let after = shot(&saved, 0);
    assert!(brightness(&after, 125.0, 115.0) < 10);
    assert!((brightness(&after, 200.0, 250.0) as i32 - brightness(&before, 200.0, 250.0) as i32).abs() < 20);
}

#[test]
fn links_notes_and_fields_are_removed_and_the_title_is_mentioned() {
    use lopdf::{Object, dictionary};
    let page = "BT /F 10 Tf 20 200 Td (SECRET) Tj ET BT /F 10 Tf 20 100 Td (Other) Tj ET";
    let mut doc = lopdf::Document::load_mem(&build(helvetica(), None, &[page])).unwrap();
    let rect = |y: i32| [20, y, 80, y + 10].map(Object::from).to_vec();
    let text = |s: &str| Object::string_literal(s);
    let link = |y: i32, address: &str| {
        dictionary! {
            "Type" => "Annot", "Subtype" => "Link", "Rect" => rect(y),
            "A" => dictionary! { "S" => "URI", "URI" => text(address) },
        }
    };
    let gone = doc.add_object(link(200, "https://example.com/SECRET"));
    let kept = doc.add_object(link(100, "https://example.com/other"));
    let note = doc.new_object_id();
    let popup = doc.add_object(dictionary! { "Subtype" => "Popup", "Parent" => note, "Rect" => rect(10) });
    doc.objects.insert(note, dictionary! { "Subtype" => "Text", "Rect" => rect(200), "Contents" => text("SECRET"), "Popup" => popup }.into());
    let group = doc.new_object_id();
    let widget = doc.add_object(dictionary! { "Subtype" => "Widget", "Rect" => rect(202), "Parent" => group });
    doc.objects.insert(group, dictionary! { "FT" => "Tx", "T" => text("name"), "V" => text("SECRET"), "Kids" => vec![widget.into()] }.into());
    let info = doc.add_object(dictionary! { "Title" => text("About secrets") });
    doc.trailer.set("Info", info);
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let id = doc.page_iter().next().unwrap();
    let part = doc.add_object(dictionary! { "S" => "P", "P" => root, "Pg" => id, "ActualText" => text("SECRET") });
    let catalog = doc.get_object_mut(root).unwrap().as_dict_mut().unwrap();
    // Some forms have all values a second time.
    catalog.set("AcroForm", dictionary! { "Fields" => vec![group.into()], "XFA" => text("<name>SECRET</name>") });
    catalog.set("StructTreeRoot", dictionary! { "Type" => "StructTreeRoot", "K" => part });
    let page = doc.get_object_mut(id).unwrap().as_dict_mut().unwrap();
    page.set("Annots", [gone, kept, note, popup, widget].map(Object::from).to_vec());
    page.set("PieceInfo", dictionary! { "Draw" => dictionary! { "Private" => text("SECRET") } });
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();

    let mut pdf = open(&bytes);
    let done = black_out(&mut pdf, [15.0, 195.0, 90.0, 215.0]);
    assert_eq!(done, edit::Redacted { is_picture: false, is_mentioned: true });
    let all = everything_in(&pdf.to_bytes().unwrap());
    assert!(!has(&all, "SECRET"), "{}", String::from_utf8_lossy(&all));
    assert!(has(&all, "https://example.com/other") && has(&all, "Other"));
}

#[test]
fn what_was_filled_in_on_a_deleted_page_is_gone_from_the_file() {
    use lopdf::{Object, ObjectId, dictionary};
    let page = "BT /F 10 Tf 20 200 Td (Text) Tj ET";
    let mut doc = lopdf::Document::load_mem(&build(helvetica(), None, &[page, page])).unwrap();
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    let text = |s: &str| Object::string_literal(s);
    let rect = || [20_i32, 100, 80, 110].map(Object::from).to_vec();
    // One field is only on the second page, one is in a group there, and one is on both pages.
    let single = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "Rect" => rect(), "FT" => "Tx", "T" => text("single"), "V" => text("SECRET"),
    });
    let [outer, inner, shared] = [(); 3].map(|()| doc.new_object_id());
    let mut place = |field: ObjectId| {
        doc.add_object(dictionary! { "Type" => "Annot", "Subtype" => "Widget", "Rect" => rect(), "Parent" => field })
    };
    let (alone, first, second) = (place(inner), place(shared), place(shared));
    let field = |name: &str, value: &str, kids: Vec<Object>| {
        dictionary! { "FT" => "Tx", "T" => text(name), "V" => text(value), "Kids" => kids }
    };
    let mut nested = field("inner", "SECRET", vec![alone.into()]);
    nested.set("Parent", outer);
    doc.objects.insert(inner, nested.into());
    doc.objects.insert(outer, dictionary! { "T" => text("SECRET group"), "Kids" => vec![inner.into()] }.into());
    doc.objects.insert(shared, field("shared", "On both", vec![first.into(), second.into()]).into());
    let note = doc.add_object(dictionary! { "Type" => "Annot", "Subtype" => "Text", "Rect" => rect(), "Contents" => text("SECRET") });
    // The structure has a chapter on both pages, with a paragraph on the first
    // one and a picture on the second one. Only what is in it says where that is.
    let [tree, chapter] = [(); 2].map(|()| doc.new_object_id());
    let paragraph = doc.add_object(dictionary! { "S" => "P", "P" => chapter, "Pg" => pages[0], "K" => 0, "ActualText" => text("Paragraph") });
    let content = dictionary! { "Type" => "MCR", "Pg" => pages[1], "MCID" => 0 };
    let link = dictionary! { "Type" => "OBJR", "Pg" => pages[1], "Obj" => note };
    let picture = doc.add_object(dictionary! {
        "S" => "Figure", "P" => chapter, "Alt" => text("SECRET"), "K" => vec![content.into(), link.into()],
    });
    let parts = [paragraph, picture].map(Object::from).to_vec();
    doc.objects.insert(chapter, dictionary! { "S" => "Sect", "P" => tree, "T" => text("Chapter"), "K" => parts }.into());
    doc.objects.insert(tree, dictionary! { "Type" => "StructTreeRoot", "K" => chapter }.into());
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let catalog = doc.get_object_mut(root).unwrap().as_dict_mut().unwrap();
    let fields = [single, outer, shared].map(Object::from).to_vec();
    catalog.set("AcroForm", dictionary! { "Fields" => fields, "XFA" => text("<single>SECRET</single>") });
    catalog.set("StructTreeRoot", tree);
    for (page, places) in pages.iter().zip([vec![first], vec![single, alone, second, note]]) {
        let places: Vec<Object> = places.into_iter().map(Object::from).collect();
        doc.get_object_mut(*page).unwrap().as_dict_mut().unwrap().set("Annots", places);
    }
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();

    let mut pdf = open(&bytes);
    pdf.delete_pages(&HashSet::from([pdf.pages()[1]])).unwrap();
    pdf.commit("Delete pages");
    let bytes = pdf.to_bytes().unwrap();
    let all = everything_in(&bytes);
    assert!(!has(&all, "SECRET"), "{}", String::from_utf8_lossy(&all));
    for kept in ["On both", "Paragraph", "Chapter"] {
        assert!(has(&all, kept), "{kept} is not only on the deleted page");
    }
    let saved = open(&bytes);
    let names: Vec<_> = rusticpdf::form::fields(&saved, saved.pages()[0]).into_iter().map(|f| f.name).collect();
    assert_eq!(names, ["shared"]);
    pdf.undo();
    let all = everything_in(&pdf.to_bytes().unwrap());
    assert_eq!(String::from_utf8_lossy(&all).matches("SECRET").count(), 6, "undo brings all of it back");
}

#[test]
fn files_of_other_programs_keep_their_text_when_something_is_blacked_out() {
    // One page has a picture and text in a form, a clip and a gradient.
    for (file, word) in [(CHROME, "quick"), (FORMS, "nested"), (FORMS, "standard")] {
        let mut pdf = open(file);
        let s = scene(&pdf, 0);
        let count = |s: &Scene| lines(s).concat().chars().filter(|c| !c.is_whitespace()).count();
        let Some(i) = lines(&s).iter().position(|l| l.contains(word)) else { panic!("{word} not in {:#?}", lines(&s)) };
        let start = s.text(i, 0..s.lines[i].units.len()).find(word).unwrap();
        let quad = s.quad(&Selection::Text { line: i, units: start..start + word.len() });
        let before = shot(&pdf, 0);
        let view = s.page_box.to_view();
        let done = edit::redact(&mut pdf, &s, (view.apply(quad[0]), view.apply(quad[2])), &ENGINE).unwrap();
        assert!(!done.is_picture, "{word}");
        let saved = open(&pdf.to_bytes().unwrap());
        let after = scene(&saved, 0);
        assert_eq!(count(&after), count(&s) - word.len(), "{word}: {:#?}", lines(&after));
        assert_eq!(after.pictures.len(), s.pictures.len());
        assert_eq!(diff(&saved, 0, &before, &shot(&saved, 0), &[quad_grown(&quad)]), 0, "{word}");
    }
}

fn quad_grown(q: &Quad) -> Quad {
    quad_of(&Affine::IDENTITY, q[0].0 - 1.5, q[0].1 - 1.5, q[2].0 + 1.5, q[2].1 + 1.5)
}

#[test]
fn text_in_a_mask_turns_the_page_into_a_picture() {
    use lopdf::{Object, Stream, dictionary};
    let page = "/Soft gs 0 0 300 300 re f";
    let mut doc = lopdf::Document::load_mem(&build(helvetica(), None, &[page])).unwrap();
    let group = dictionary! {
        "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Group" => dictionary! { "S" => "Transparency", "CS" => "DeviceGray" }, "Resources" => helvetica(),
    };
    let group = doc.add_object(Stream::new(group, b"1 g BT /F 20 Tf 20 200 Td (SECRET) Tj ET".to_vec()));
    let mask = dictionary! { "SMask" => dictionary! { "Type" => "Mask", "S" => "Luminosity", "G" => group } };
    for o in doc.objects.values_mut() {
        if let Object::Dictionary(d) = o
            && d.has(b"Font")
        {
            d.set("ExtGState", dictionary! { "Soft" => mask.clone() });
        }
    }
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();
    let mut pdf = open(&bytes);
    assert!(black_out(&mut pdf, [15.0, 190.0, 120.0, 220.0]).is_picture);
    let bytes = pdf.to_bytes().unwrap();
    assert!(!has(&everything_in(&bytes), "SECRET"));
    assert!(brightness(&shot(&open(&bytes), 0), 60.0, 205.0) < 10);
}

#[test]
fn a_font_without_widths_turns_the_page_into_a_picture() {
    // It is only similar to a standard font, so some letters could be next to
    // where they seem to be, and stay in the file below the black.
    let page = "BT /F 10 Tf 20 200 Td (Account SECRET) Tj ET";
    let mut pdf = open(&build(standard_font("Verdana"), None, &[page]));
    assert!(black_out(&mut pdf, [60.0, 195.0, 80.0, 212.0]).is_picture);
    let saved = open(&pdf.to_bytes().unwrap());
    assert!(lines(&scene(&saved, 0)).is_empty());
    // The width of a standard font is certain.
    let mut pdf = open(&build(standard_font("Times-Bold"), None, &[page]));
    assert_eq!(black_out(&mut pdf, [60.0, 195.0, 80.0, 212.0]), NOT_A_PICTURE);
}

#[test]
fn a_mark_is_taken_off_a_part_of_the_text() {
    use rusticpdf::edit::{Mark, mark_text, marks_on, unmark_text};
    let mut pdf = open(&build(helvetica(), None, &["BT /F 20 Tf 20 200 Td (One two three) Tj ET"]));
    let first = scene(&pdf, 0);
    let quad = |units| [first.quad(&Selection::Text { line: 0, units })];
    for mark in [Mark::Highlight, Mark::Strike] {
        let s = scene(&pdf, 0);
        mark_text(&mut pdf, &s, &quad(0..13), mark, [1.0, 0.9, 0.3]).unwrap();
        let s = scene(&pdf, 0);
        assert_eq!(marks_on(&s, &quad(4..7), mark).len(), 1);
        unmark_text(&mut pdf, &s, &quad(4..7), mark).unwrap();
        let s = scene(&pdf, 0);
        let count = |units| marks_on(&s, &quad(units), mark).len();
        assert_eq!([count(0..3), count(4..7), count(8..13)], [1, 0, 1], "{mark:?}");
    }
    // The other kind of mark is still there.
    let s = scene(&pdf, 0);
    unmark_text(&mut pdf, &s, &quad(0..13), Mark::Strike).unwrap();
    let s = scene(&pdf, 0);
    assert_eq!(s.drawings.len(), 1);
    assert_eq!(marks_on(&s, &quad(0..13), Mark::Highlight).len(), 1);
}

#[test]
fn links_lead_to_places_in_the_file() {
    use lopdf::{Document, Object, dictionary};
    use rusticpdf::link::{self, Target};
    let mut doc = Document::load_mem(&build(helvetica(), None, &["BT ET", "BT ET"])).unwrap();
    let pages: Vec<_> = doc.get_pages().into_values().collect();
    let place = |top: i64| Object::from(vec![pages[1].into(), "XYZ".into(), 0.into(), top.into(), Object::Null]);
    let text = |s: &str| Object::string_literal(s);
    // Places with a name: in a tree, and in the list that old files have.
    let first = dictionary! { "Limits" => vec![text("a"), text("b")], "Names" => vec![text("a"), place(10)] };
    let named = Object::from(dictionary! { "D" => place(200) });
    let second = dictionary! { "Limits" => vec![text("m"), text("z")], "Names" => vec![text("m"), place(10), text("part"), named] };
    let tree = dictionary! { "Kids" => vec![Object::from(first), Object::from(second)] };
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let catalog = doc.get_object_mut(root).unwrap().as_dict_mut().unwrap();
    catalog.set("Names", dictionary! { "Dests" => tree });
    catalog.set("Dests", dictionary! { "Old" => place(250) });

    let action = |kind: &str, key: &str, value: Object| Object::from(dictionary! { "S" => kind, key => value });
    let links = [
        ("Dest", place(250)),
        ("A", action("GoTo", "D", text("part"))),
        ("Dest", "Old".into()),
        ("A", action("URI", "URI", text("https://example.com"))),
        ("A", action("URI", "URI", text("file:///tmp/program"))),
        ("Dest", text("missing")),
    ];
    let mut all: Vec<Object> = vec![];
    for (i, (key, value)) in links.into_iter().enumerate() {
        let y = 20 * i as i64;
        let area: Vec<Object> = vec![10.into(), y.into(), 50.into(), (y + 10).into()];
        all.push(doc.add_object(dictionary! { "Type" => "Annot", "Subtype" => "Link", "Rect" => area, key => value }).into());
    }
    doc.get_object_mut(pages[0]).unwrap().as_dict_mut().unwrap().set("Annots", all);
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();

    let pdf = open(&bytes);
    let lead = |i: usize| link::at(&pdf, pdf.pages()[0], (20.0, 20.0 * i as f64 + 5.0));
    let second_page = |down: f64| Some(Target::Page { page: pdf.pages()[1], down });
    assert_eq!([lead(0), lead(1), lead(2)], [second_page(50.0), second_page(100.0), second_page(50.0)]);
    assert_eq!(lead(3), Some(Target::Address("https://example.com".into())));
    // Nothing that could start a program, no unknown name, and nothing beside the links.
    assert_eq!([lead(4), lead(5), lead(9)], [None, None, None]);
}

#[test]
fn links_are_added_changed_and_removed() {
    use rusticpdf::link::{self, Target};
    let mut pdf = open(&build(helvetica(), None, &["BT ET", "BT ET"]));
    let first = pdf.pages()[0];
    // Two lines of a text, with a gap between them.
    let lines = [100.0, 80.0].map(|y| quad_of(&Affine::IDENTITY, 10.0, y, 60.0, y + 10.0));
    link::add(&mut pdf, first, &lines, &Target::Address("https://example.com/ä".into()));
    assert!(pdf.commit("Add link"));

    let mut pdf = open(&pdf.to_bytes().unwrap());
    let (first, second) = (pdf.pages()[0], pdf.pages()[1]);
    let lead = |pdf: &Pdf, y: f64| link::at(pdf, first, (20.0, y));
    let address = Some(Target::Address("https://example.com/%C3%A4".into()));
    assert_eq!([lead(&pdf, 105.0), lead(&pdf, 95.0), lead(&pdf, 85.0)], [address.clone(), None, address.clone()]);
    // A part of its text belongs to it, but not a text that it is only a small part of.
    assert_eq!(link::covering(&pdf, first, &lines[..1]), Some(0));
    assert_eq!(link::covering(&pdf, first, &[quad_of(&Affine::IDENTITY, 10.0, 0.0, 200.0, 110.0)]), None);

    let page = Target::Page { page: second, down: 40.0 };
    link::change(&mut pdf, first, 0, &page);
    pdf.commit("Change link");
    assert_eq!(lead(&pdf, 85.0), Some(page));
    link::remove(&mut pdf, first, 0);
    pdf.commit("Remove link");
    assert_eq!(lead(&pdf, 85.0), None);
    pdf.undo();
    pdf.undo();
    assert_eq!(lead(&pdf, 85.0), address);
}
