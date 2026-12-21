//! End-to-end tests: edit, save, reload, render – and compare pixels.

use pdf_editor::document::{Pdf, Resolve};
use pdf_editor::edit;
use pdf_editor::geom::{Affine, Quad, quad_contains};
use pdf_editor::pdfium::{Engine, Image, View};
use pdf_editor::scene::{Granularity, Scene, Selection};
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
    let pairs = a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).enumerate();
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
    edit::set_color(&mut pdf, &s, line, &one, [1.0, 0.0, 0.0]).unwrap();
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
fn save_is_atomic_and_keeps_the_original_on_failure() {
    let dir = std::env::temp_dir().join(format!("pdf-editor-test-{}", std::process::id()));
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
    use lopdf::dictionary;
    dictionary! { "Font" => dictionary! { "F" => dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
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
    let content = String::from_utf8(pdf.page_content(pdf.pages()[0])).unwrap();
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
