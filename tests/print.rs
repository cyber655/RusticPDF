//! Prints into a file, without a dialog or a printer. macOS only prints from the
//! main thread, so this runs without the usual test harness.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use pdf_editor::document::Pdf;
    use pdf_editor::pdfium::{Engine, View};
    use pdf_editor::print;
    use std::path::{Path, PathBuf};

    /// A blue page with a red square in the corner that is at the top left
    /// before turning, and two notes: green is meant for paper, black is not.
    fn sample(media: [i32; 4], crop: [i32; 4], rotate: i32) -> Vec<u8> {
        let [x0, y0, _, y1] = crop;
        let content = format!(
            "0 0 1 rg {} {} {} {} re f 1 0 0 rg {x0} {} 40 40 re f",
            media[0], media[1], media[2] - media[0], media[3] - media[1], y1 - 40
        );
        let note = |x: i32, flags: i32, look: i32| {
            let r = format!("{} {} {} {}", x, y0 + 100, x + 50, y0 + 150);
            format!("<</Type/Annot/Subtype/Stamp/Rect[{r}]/F {flags}/AP<</N {look} 0 R>>>>")
        };
        let look = |color: &str| {
            let c = format!("{color} rg 0 0 50 50 re f");
            format!("<</Type/XObject/Subtype/Form/BBox[0 0 50 50]/Resources<<>>/Length {}>>stream\n{c}\nendstream", c.len())
        };
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".into(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
            format!(
                "<</Type/Page/Parent 2 0 R/MediaBox{media:?}/CropBox{crop:?}/Rotate {rotate}/Contents 4 0 R/Annots[5 0 R 6 0 R]>>"
            )
            .replace(',', ""),
            format!("<</Length {}>>stream\n{content}\nendstream", content.len()),
            note(x0 + 100, 4, 7),
            note(x0 + 200, 0, 8),
            look("0 1 0"),
            look("0 0 0"),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut at = vec![];
        for (i, o) in objects.iter().enumerate() {
            at.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let start = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).bytes());
        at.iter().for_each(|a| out.extend(format!("{a:010} 00000 n \n").bytes()));
        out.extend(format!("trailer<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF", at.len() + 1).bytes());
        out
    }

    /// Paper size and where matching pixels are: left, top, right, bottom.
    fn find(engine: &Engine, pdf: &Path, color: fn(&[u8]) -> bool) -> ([f64; 2], Option<[f64; 4]>) {
        let bytes = std::fs::read(pdf).unwrap();
        let opened = Pdf::open(&bytes, engine).unwrap();
        let (w, h) = opened.page_box(opened.pages()[0]).size();
        let size = [w.round() as u32, h.round() as u32];
        let view = View { page_px: [w as f32, h as f32], origin: [0.0; 2], size };
        let image = engine.run(move |p| p.render(&bytes, 0, view)).unwrap();
        let hits = image.rgba.as_chunks::<4>().0.iter().enumerate().filter(|(_, px)| color(*px));
        let found = hits.fold(None, |found: Option<[f64; 4]>, (i, _)| {
            let (x, y) = ((i as u32 % size[0]) as f64, (i as u32 / size[0]) as f64);
            let [l, t, r, b] = found.unwrap_or([x, y, x, y]);
            Some([l.min(x), t.min(y), r.max(x + 1.0), b.max(y + 1.0)])
        });
        ([w, h], found)
    }

    fn close(a: [f64; 4], b: [f64; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1.6)
    }

    fn pages_are_centered(engine: &Engine, out: &Path) {
        // Page box, visible part, rotation, "Scaling" in the dialog.
        let cases = [
            ([0, 0, 595, 842], [0, 0, 595, 842], 0, 1.0),
            ([0, 0, 842, 595], [0, 0, 842, 595], 0, 1.0),
            ([0, 0, 595, 842], [0, 0, 595, 842], 90, 1.0),
            ([0, 0, 595, 842], [0, 0, 595, 842], 180, 1.0),
            ([0, 0, 612, 792], [0, 0, 612, 792], 0, 1.0),
            ([0, 0, 1191, 842], [0, 0, 1191, 842], 0, 1.0),
            ([0, 0, 300, 400], [0, 0, 300, 400], 0, 1.0),
            ([0, 0, 400, 400], [0, 0, 400, 400], 0, 1.0),
            ([-50, 20, 600, 800], [30, 60, 430, 560], 0, 1.0),
            ([-50, 20, 600, 800], [30, 60, 430, 560], 270, 1.0),
            ([0, 0, 595, 842], [0, 0, 595, 842], 0, 0.5),
            ([0, 0, 600, 300], [0, 0, 600, 300], 0, 0.8),
        ];
        for case in cases {
            let (media, crop, rotate, scale) = case;
            print::to_file(&sample(media, crop, rotate), out, scale).unwrap();
            let ([pw, ph], page) = find(engine, out, |p| p[0] < 200 || p[1] < 200);
            let (mut w, mut h) = ((crop[2] - crop[0]) as f64, (crop[3] - crop[1]) as f64);
            // Corner of the red square, in quarter turns clockwise from the top left.
            let mut corner = rotate / 90;
            if rotate % 180 != 0 {
                (w, h) = (h, w);
            }
            if (w > h) != (pw > ph) && w != h {
                (w, h) = (h, w);
                corner += 3;
            }
            let k = (pw / w).min(ph / h).min(1.0) * scale;
            let (w, h) = (w * k, h * k);
            let (l, t) = ((pw - w) / 2.0, (ph - h) / 2.0);
            let page = page.expect("nothing printed");
            assert!(close(page, [l, t, l + w, t + h]), "{case:?} on {pw}x{ph}: {page:?}");
            let s = 40.0 * k;
            let (x, y) = [(l, t), (l + w - s, t), (l + w - s, t + h - s), (l, t + h - s)][corner as usize % 4];
            let red = find(engine, out, |p| p[0] > 200 && p[1] < 100 && p[2] < 100).1.expect("no mark");
            assert!(close(red, [x, y, x + s, y + s]), "{case:?}: mark at {red:?}");
            assert!(find(engine, out, |p| p[1] > 200 && p[0] < 100 && p[2] < 100).1.is_some(), "{case:?}: note missing");
            assert!(find(engine, out, |p| p[..3].iter().all(|v| *v < 60)).1.is_none(), "{case:?}: screen-only note");
        }
        println!("{} layouts are right", cases.len());
    }

    pub fn main() {
        let engine = Engine::start().unwrap();
        let out = std::env::temp_dir().join(format!("pdf-editor-print-{}.pdf", std::process::id()));
        // Other files can be given for a wider check.
        let mut files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_file()).collect();
        if files.is_empty() {
            pages_are_centered(&engine, &out);
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
            files = ["chrome.pdf", "forms_and_clips.pdf"].map(|f| dir.join(f)).into();
        }
        let mut failed = 0;
        for file in &files {
            let Ok(pdf) = Pdf::open_path(file, &engine) else { continue };
            let result =
                pdf.to_bytes().and_then(|b| print::to_file(&b, &out, 1.0)).and_then(|_| Pdf::open_path(&out, &engine));
            let (found, wanted) = (result.map(|p| p.pages().len()), pdf.pages().len());
            if !matches!(found, Ok(n) if n == wanted) {
                failed += 1;
                eprintln!("{}: {found:?} instead of {wanted} pages", file.display());
            }
            if let Some(keep) = std::env::var_os("SHOTS") {
                let _ = std::fs::copy(&out, Path::new(&keep).join(file.file_name().unwrap()));
            }
            let _ = std::fs::remove_file(&out);
        }
        println!("printed {} files, {failed} failed", files.len());
        assert_eq!(failed, 0);
    }
}
