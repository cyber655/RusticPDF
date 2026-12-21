//! Temporary: writes a fingerprint of the saved file after many edits, to
//! compare before and after a refactoring. Copy to `tests/zz_same_output.rs`,
//! run with `FINGERPRINT=<file> cargo test --test zz_same_output`, then delete.
//! If it no longer compiles, the functions it calls have changed: adapt the
//! calls here before taking the first fingerprint.

use pdf_editor::document::Pdf;
use pdf_editor::edit;
use pdf_editor::flow::{Flow, change, joined, paragraph};
use pdf_editor::geom::Affine;
use pdf_editor::pdfium::Engine;
use pdf_editor::scene::{Scene, Selection};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Every line and picture gets each of these edits, starting from the original.
type Edit = fn(&mut Pdf, &Scene, &Selection) -> anyhow::Result<()>;

const EDITS: [(&str, Edit); 5] = [
    ("replace", |pdf, s, sel| match sel {
        // Letters most subset fonts lack, so stand-in fonts are covered, too.
        Selection::Text { line, units } => edit::replace_text(pdf, s, *line, units, "Größe 5€ Жx").map(|_| ()),
        _ => Ok(()),
    }),
    ("correct", |pdf, s, sel| match sel {
        Selection::Text { line, units } => edit::replace_text(pdf, s, *line, &(units.end / 2..units.end / 2 + 1), "xy").map(|_| ()),
        _ => Ok(()),
    }),
    ("turn", |pdf, s, sel| edit::transform(pdf, s, sel, &Affine::rotate_deg(3.0))),
    ("color", |pdf, s, sel| match sel {
        Selection::Text { .. } => edit::set_color(pdf, s, sel, [1.0, 0.0, 0.0]),
        _ => Ok(()),
    }),
    ("delete", |pdf, s, sel| edit::delete(pdf, s, sel)),
];

fn hash(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

#[test]
fn fingerprint() {
    let target = std::env::var("FINGERPRINT").expect("set FINGERPRINT to the file to write");
    let engine = Engine::start().unwrap();
    let mut out = String::new();
    for name in ["chrome.pdf", "forms_and_clips.pdf"] {
        let bytes = std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let mut pdf = Pdf::open(&bytes, &engine).unwrap();
        for page in pdf.pages().to_vec() {
            let scene = Scene::build(&pdf, page, &engine.std_widths);
            let lines = (0..scene.lines.len()).map(|line| Selection::Text { line, units: 0..scene.lines[line].units.len() });
            let all: Vec<Selection> = lines.chain((0..scene.pictures.len()).map(Selection::Picture)).collect();
            for sel in &all {
                for (what, edit) in EDITS {
                    let done = edit(&mut pdf, &scene, sel).map_err(|e| format!("{e:#}"));
                    let (saved, preview) = (hash(&pdf.to_bytes().unwrap()), hash(&pdf.single_page(page)));
                    out += &format!("{name} {page:?} {sel:?} {what} {done:?} {saved:016x} {preview:016x}\n");
                    pdf.rollback();
                }
            }
        }
    }
    for (name, bytes) in retype_documents() {
        let mut pdf = Pdf::open(&bytes, &engine).unwrap();
        for page in pdf.pages().to_vec() {
            let scene = Scene::build(&pdf, page, &engine.std_widths);
            for line in 0..scene.lines.len() {
                for whole in [false, true] {
                    let flow = if whole { Flow::whole(&scene, &paragraph(&scene, line)) } else { Flow::of(&scene, line) };
                    let before = flow.segments(&scene);
                    // One line takes changes only in itself, a paragraph anywhere.
                    let own = if whole { before.len() } else { 1 };
                    let text: Vec<char> = joined(&before[..own]).chars().collect();
                    let (n, all) = (text.len(), |r: std::ops::Range<usize>| text[r].iter().collect::<String>());
                    let long = " several surprisingly long words that need a lot of room";
                    let texts = [
                        all(0..n),
                        String::new(),
                        "New".into(),
                        format!("  {}", all(0..n)),
                        format!("{}{long}{long}", all(0..n)),
                        format!("{}{long} {}", all(0..n / 3), all(n / 3..n)),
                        format!("{} Größe 5€ Жx {}", all(0..n / 2), all(n / 2..n)),
                        all(n / 3..n),
                        all(0..n / 2),
                        format!("{}{}", all(0..n / 4), all(n * 2 / 3..n)),
                        format!("{}{}", all(0..n / 2), all((n / 2 + 1).min(n)..n)),
                    ];
                    // A shorter first word may move up into a line that stays the same.
                    let shorter = (1..own).map(|i| {
                        let mut s = before.clone();
                        let rest = s[i].text.find(' ').unwrap_or(s[i].text.len());
                        s[i].text.replace_range(1..rest, "");
                        s
                    });
                    let changed = texts.iter().map(|new| {
                        let mut s = before.clone();
                        change(&mut s[..own], new);
                        s
                    });
                    for (t, segments) in changed.chain(shorter).enumerate() {
                        let done = edit::retype(&mut pdf, &scene, &flow, &segments, &edit::Format::default(), None).map_err(|e| format!("{e:#}"));
                        let (saved, preview) = (hash(&pdf.to_bytes().unwrap()), hash(&pdf.single_page(page)));
                        let done = hash(format!("{done:?}").as_bytes());
                        out += &format!("{name} {line} of {} whole={whole} text{t} {done:016x} {saved:016x} {preview:016x}\n", flow.lines.len());
                        pdf.rollback();
                    }
                }
            }
        }
    }
    std::fs::write(target, out).unwrap();
}

fn retype_documents() -> Vec<(&'static str, Vec<u8>)> {
    let fixture = |name: &str| std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let paragraph = "BT /F1 12 Tf 72 700 Td (This paragraph has a few lines of text that were) Tj ET
        BT /F1 12 Tf 72 685 Td (wrapped at the edge of a column by the program that) Tj ET
        BT /F1 12 Tf 72 670 Td (wrote the file, and it ends here.) Tj ET
        BT /F1 12 Tf 72 600 Td (Another paragraph.) Tj ET";
    let divided = "BT /F1 12 Tf 72 700 Td (This paragraph has forward-looking words and some state-) Tj ET
        BT /F1 12 Tf 72 685 Td (ments that were divided at the end of the line, forward-) Tj ET
        BT /F1 12 Tf 72 670 Td (looking or not.) Tj ET";
    // The hyphen is a run of its own.
    let hyphen = "BT /F1 12 Tf 72 700 Td (This paragraph has some words and state) Tj (-) Tj ET
        BT /F1 12 Tf 72 685 Td (mentsthatwere divided at the end of the line, and) Tj ET
        BT /F1 12 Tf 72 670 Td (it ends here.) Tj ET";
    // Scaled, kerned, several runs in a line, colors and a clip.
    let kerned = "q 60 600 400 200 re W n 0.5 0 0 0.5 0 0 cm 1 0 0 rg
        BT /F1 24 Tf 90 Tz 1 Tc 144 1400 Td [(This par) 80 (agraph has a )] TJ 0 0 1 rg (few lines of text that) Tj ( were) Tj ET
        BT /F1 24 Tf 144 1370 Td [(wrapped at) -400 (the edge of a) 30 ( column by the)] TJ ( program that) Tj ET
        BT /F1 24 Tf 144 1340 Td (wrote the file, and) Tj ( it ends here.) Tj ET Q";
    vec![
        ("chrome", fixture("chrome.pdf")),
        ("forms", fixture("forms_and_clips.pdf")),
        ("paragraph", document(0, paragraph)),
        ("turned", document(90, paragraph)),
        ("divided", document(0, divided)),
        ("hyphen", document(0, hyphen)),
        ("kerned", document(0, kerned)),
    ]
}

fn document(rotate: i32, content: &str) -> Vec<u8> {
    let objects = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".into(),
        format!("<</Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Rotate {rotate} /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>"),
        format!("<</Length {}>>\nstream\n{content}\nendstream", content.len() + 1),
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>".into(),
    ];
    let mut out = "%PDF-1.7\n".to_string();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, o) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
    }
    let at = out.len();
    out += &format!("{table}trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{at}\n%%EOF\n", objects.len() + 1);
    out.into_bytes()
}
