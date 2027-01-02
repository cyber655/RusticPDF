//! Drives the real interface: clicks, drags, typing and dropped files.
//! Set `SHOTS=<dir>` to save screenshots.

use egui_kittest::{Harness, kittest::Queryable};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, Vec2, vec2};
use rusticpdf::app::commands::Command;
use rusticpdf::app::default_app::System;
use rusticpdf::app::install::Installer;
use rusticpdf::app::updates::{Source, Version};
use rusticpdf::app::{App, Screen, Settings, WindowPlace};
use rusticpdf::document::Pdf;
use rusticpdf::edit::{TracedPage, add_traced};
use rusticpdf::geom::{Affine, quad_center};
use rusticpdf::ocr::{Reader, Scan};
use rusticpdf::pdfium::{Engine, View};
use rusticpdf::picture::NewPicture;
use rusticpdf::scene::{Granularity, Line, Scene, Selection};
use rusticpdf::shape::{Kind, Shape};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

static ENGINE: LazyLock<Engine> = LazyLock::new(|| Engine::start().unwrap());

type Ui<'a> = Harness<'a, Option<App>>;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

fn start<'a>(file: Option<&str>) -> Ui<'a> {
    start_with(file, Settings::default)
}

/// Letters missing in the font of the interface come from the system, as in the real app.
fn system_fonts(ctx: &egui::Context) {
    ctx.add_font_provider(Arc::new(egui_system_font_provider::SystemFontProvider::default()));
}

fn start_with<'a>(file: Option<&str>, settings: impl Fn() -> Settings + 'a) -> Ui<'a> {
    let file = file.map(fixture);
    // Without `.wgpu()`, which starts a graphics device for every test: Windows on ARM runs out of memory then.
    // This way only the tests that call `render` start one.
    let mut h = Harness::builder().with_size([1240.0, 896.0]).with_pixels_per_point(2.0).with_step_dt(1.0 / 60.0).with_context_setup(system_fonts).build_ui_state(
        move |ui, app: &mut Option<App>| {
            let app = app.get_or_insert_with(|| {
                let mut a = App::new(ui.ctx(), ENGINE.clone(), settings());
                // Most tests were written for whole lines.
                a.granularity = Granularity::Line;
                a.can_paste = || false;
                a.clipboard_picture = || None;
                // The same height on every system, for clicks at fixed places.
                a.menus_in_window = false;
                if let Some(f) = &file {
                    a.open_path(f);
                }
                a
            });
            app.show(ui);
        },
        None,
    );
    settle(&mut h);
    h
}

/// Run frames until background drawing has finished.
fn settle(h: &mut Ui) {
    for _ in 0..200 {
        h.run_steps(3);
        if app(h).is_idle() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(3);
}

fn app<'b>(h: &'b mut Ui) -> &'b mut App {
    h.state_mut().as_mut().unwrap()
}

fn shot(h: &mut Ui, name: &str) {
    settle(h);
    if let Some(dir) = std::env::var_os("SHOTS") {
        h.render().unwrap().save(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
    }
}

fn scene(h: &mut Ui, page: usize) -> Scene {
    let pdf = &app(h).open.as_ref().unwrap().pdf;
    Scene::build(pdf, pdf.pages()[page], &ENGINE.std_widths)
}

fn lines(h: &mut Ui, page: usize) -> Vec<String> {
    let s = scene(h, page);
    (0..s.lines.len()).map(|i| s.text(i, 0..s.lines[i].units.len())).collect()
}

/// Screen position of the first letter of a word.
fn word(h: &mut Ui, text: &str) -> Pos2 {
    let s = scene(h, 0);
    for (i, l) in s.lines.iter().enumerate() {
        if let Some(at) = s.text(i, 0..l.units.len()).find(text) {
            let u = &l.units[at];
            let p = l.frame.apply(((u.x0 + u.x1) / 2.0, l.size * 0.3));
            return app(h).screen_pos(s.page, p).unwrap();
        }
    }
    panic!("{text} not found");
}

fn button(h: &mut Ui, pos: Pos2, pressed: bool, modifiers: Modifiers) {
    h.event_modifiers(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }, modifiers);
    h.step();
}

fn click(h: &mut Ui, pos: Pos2) {
    h.event(Event::PointerMoved(pos));
    h.step();
    button(h, pos, true, Modifiers::NONE);
    button(h, pos, false, Modifiers::NONE);
}

fn double_click(h: &mut Ui, pos: Pos2) {
    click(h, pos);
    click(h, pos);
    h.run_steps(2);
}

/// Two separate clicks: the second one puts the cursor there.
fn click_twice(h: &mut Ui, pos: Pos2) {
    click(h, pos);
    h.run_steps(20);
    click(h, pos);
    h.run_steps(2);
}

fn drag(h: &mut Ui, from: Pos2, path: &[Pos2]) {
    drag_with(h, from, path, Modifiers::NONE);
}

fn drag_with(h: &mut Ui, from: Pos2, path: &[Pos2], modifiers: Modifiers) {
    h.event_modifiers(Event::PointerMoved(from), modifiers);
    h.step();
    button(h, from, true, modifiers);
    for p in path {
        h.event_modifiers(Event::PointerMoved(*p), modifiers);
        h.step();
    }
    button(h, *path.last().unwrap(), false, modifiers);
    h.event_modifiers(Event::PointerMoved(*path.last().unwrap()), Modifiers::NONE);
    h.run_steps(2);
}

fn select_picture(h: &mut Ui) -> (Pos2, Pos2, Vec2) {
    let s = scene(h, 0);
    let sel = Selection::Picture(0);
    let (quad, center) = (s.quad(&sel), s.center(&sel));
    let at = |h: &mut Ui, p| app(h).screen_pos(s.page, p).unwrap();
    let center = at(h, center);
    let top = at(h, quad[3]) + (at(h, quad[2]) - at(h, quad[3])) / 2.0;
    click(h, center);
    assert_eq!(app(h).selected.as_ref().map(|s| s.sel.clone()), Some(sel));
    let up = (top - center).normalized();
    (center, top + up * 26.0, up)
}

fn angle(h: &mut Ui) -> f64 {
    let s = scene(h, 0);
    -s.angle(&Selection::Picture(0))
}

#[test]
fn welcome_screen_opens_a_dropped_file() {
    let mut h = start(None);
    shot(&mut h, "0_welcome");
    assert!(h.query_by_label("New tab").is_some() && h.query_by_label("Close New tab").is_none());
    drop_file(&mut h, Pos2::new(600.0, 400.0), &["chrome.pdf"]);
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages().len(), 1);
    drop_file(&mut h, Pos2::new(600.0, 400.0), &["chrome.html"]);
    assert_eq!(app(&mut h).message_text(), Some("Only PDF files can be added."));
}

#[test]
fn text_is_edited_in_place_with_live_preview() {
    let mut h = start(Some("chrome.pdf"));
    shot(&mut h, "1_open");
    app(&mut h).granularity = Granularity::Word;
    let p = word(&mut h, "brown");
    double_click(&mut h, p);
    h.event(Event::Text("red".into()));
    h.run_steps(2);
    let wanted = "The quick red fox jumps over the lazy dog, and justified text makes the spacing";
    assert!(lines(&mut h, 0).contains(&wanted.into()), "preview: {:#?}", lines(&mut h, 0));
    shot(&mut h, "2_typing");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(lines(&mut h, 0).contains(&wanted.into()));
    assert!(app(&mut h).selected.is_some());
    // Undo is one step for the whole edit, Escape discards.
    app(&mut h).undo();
    assert!(!dirty(&mut h));
    double_click(&mut h, p);
    h.event(Event::Text("zzz".into()));
    h.run_steps(2);
    assert!(dirty_preview(&mut h, "zzz"));
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(!dirty(&mut h) && !dirty_preview(&mut h, "zzz"));
}

fn dirty(h: &mut Ui) -> bool {
    app(h).open.as_ref().unwrap().pdf.is_dirty()
}

fn dirty_preview(h: &mut Ui, text: &str) -> bool {
    lines(h, 0).iter().any(|l| l.contains(text))
}

fn keys(h: &mut Ui, key: Key, times: usize) {
    for _ in 0..times {
        h.key_press(key);
        h.run_steps(2);
    }
}

/// Deleting letters used to crash as soon as the line got shorter.
#[test]
fn letters_are_deleted_one_by_one_until_nothing_is_left() {
    for granularity in [Granularity::Line, Granularity::Word, Granularity::Letter] {
        let mut h = start(Some("chrome.pdf"));
        app(&mut h).granularity = granularity;
        let p = word(&mut h, "report");
        double_click(&mut h, p);
        h.key_press(Key::End);
        h.run_steps(2);
        keys(&mut h, Key::Backspace, 2);
        assert!(lines(&mut h, 0).contains(&"Quarterly repo".into()), "{granularity:?} {:#?}", lines(&mut h, 0));
        keys(&mut h, Key::Home, 1);
        keys(&mut h, Key::Delete, 3);
        assert!(lines(&mut h, 0).contains(&"rterly repo".into()), "{granularity:?} {:#?}", lines(&mut h, 0));
        keys(&mut h, Key::Delete, 40);
        keys(&mut h, Key::Backspace, 5);
        assert!(!dirty_preview(&mut h, "repo"));
        // Still typing: the line can be filled again.
        h.event(Event::Text("Report".into()));
        h.run_steps(3);
        assert!(lines(&mut h, 0).contains(&"Report".into()), "{:#?}", lines(&mut h, 0));
        keys(&mut h, Key::Backspace, 6);
        keys(&mut h, Key::Enter, 1);
        keys(&mut h, Key::Backspace, 3);
        assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages().len(), 1);
        assert_eq!(lines(&mut h, 0).len(), 4);
        app(&mut h).undo();
        assert!(lines(&mut h, 0).contains(&"Quarterly report".into()));
    }
}

#[test]
fn delete_key_removes_pages_only_from_the_page_list() {
    let mut h = start(Some("forms_and_clips.pdf"));
    let pages = |h: &mut Ui| app(h).open.as_ref().unwrap().pdf.pages().len();
    click(&mut h, Pos2::new(90.0, 176.0));
    let p = word(&mut h, "standard");
    double_click(&mut h, p);
    keys(&mut h, Key::Backspace, 1);
    keys(&mut h, Key::Escape, 2);
    keys(&mut h, Key::Backspace, 2);
    keys(&mut h, Key::Delete, 2);
    assert_eq!(pages(&mut h), 2);
    click(&mut h, Pos2::new(90.0, 176.0));
    keys(&mut h, Key::Delete, 1);
    assert_eq!(pages(&mut h), 1);
}

#[test]
fn cursor_goes_where_the_mouse_clicks() {
    let mut h = start(Some("chrome.pdf"));
    let first = |h: &mut Ui| lines(h, 0)[0].clone();
    // The left half of the "r" is closest to the position in front of it.
    let p = word(&mut h, "report") - vec2(3.0, 0.0);
    click_twice(&mut h, p);
    h.event(Event::Text("big ".into()));
    h.run_steps(3);
    shot(&mut h, "2b_cursor");
    assert_eq!(first(&mut h), "Quarterly big report");
    // Undo while typing takes back the typing, not the whole document.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(first(&mut h), "Quarterly report");
    // Mark a word with the mouse and replace it.
    let (from, to) = (word(&mut h, "Quarterly") - vec2(12.0, 0.0), word(&mut h, "report") - vec2(16.0, 0.0));
    let path: Vec<Pos2> = (1..=10).map(|i| from + (to - from) * (i as f32 / 10.0)).collect();
    drag(&mut h, from, &path);
    shot(&mut h, "2c_marked");
    h.event(Event::Text("Yearly".into()));
    h.run_steps(3);
    assert_eq!(first(&mut h).replace(' ', ""), "Yearlyreport");
    // A click elsewhere keeps the text and selects what was clicked.
    let p = word(&mut h, "Serif");
    click(&mut h, p);
    h.run_steps(3);
    assert!(dirty(&mut h) && app(&mut h).selected.is_some());
    assert_eq!(first(&mut h).replace(' ', ""), "Yearlyreport");
    app(&mut h).undo();
    assert!(!dirty(&mut h));
}

#[test]
fn picture_turns_with_handle_and_buttons() {
    let mut h = start(Some("chrome.pdf"));
    let (center, knob, up) = select_picture(&mut h);
    shot(&mut h, "3_selected");
    // Pull the handle a bit clockwise.
    let side = vec2(-up.y, up.x);
    let path: Vec<Pos2> = (1..=12).map(|i| knob + side * i as f32 * 4.0).collect();
    drag(&mut h, knob, &path);
    let expected = (48.0f64 / (knob - center).length() as f64).atan().to_degrees();
    let turned = angle(&mut h);
    assert!((turned - expected).abs() < 0.2, "{turned} vs {expected}");
    assert!(((turned * 10.0).round() / 10.0 - turned).abs() < 1e-3, "not a clean tenth: {turned}");
    shot(&mut h, "4_rotated");
    // Fine adjustment in the panel.
    h.get_by_label("+0.1°").click();
    h.run_steps(4);
    assert!((angle(&mut h) - turned - 0.1).abs() < 1e-3);
    h.get_by_label("0°").click();
    h.run_steps(4);
    assert!(angle(&mut h).abs() < 1e-3);
    for _ in 0..3 {
        app(&mut h).undo();
    }
    assert!(!app(&mut h).open.as_ref().unwrap().pdf.is_dirty());
}

#[test]
fn dragging_and_arrow_keys_move() {
    let mut h = start(Some("forms_and_clips.pdf"));
    let before = scene(&mut h, 0).pictures[0].matrix;
    let (center, ..) = select_picture(&mut h);
    let path: Vec<Pos2> = (1..=10).map(|i| center + vec2(5.0, 3.0) * i as f32).collect();
    drag(&mut h, center, &path);
    let zoom = {
        let page = scene(&mut h, 0).page;
        (app(&mut h).screen_pos(page, (1.0, 0.0)).unwrap() - app(&mut h).screen_pos(page, (0.0, 0.0)).unwrap()).x
    } as f64;
    let after = scene(&mut h, 0).pictures[0].matrix;
    assert!((after.e - before.e - 50.0 / zoom).abs() < 0.1, "{} {}", after.e - before.e, 50.0 / zoom);
    assert!((after.f - before.f + 30.0 / zoom).abs() < 0.1);
    assert_eq!((after.a, after.d), (before.a, before.d));
    for _ in 0..3 {
        h.key_press(Key::ArrowUp);
        h.step();
    }
    h.run_steps(80);
    let nudged = scene(&mut h, 0).pictures[0].matrix;
    assert!((nudged.f - after.f - 3.0).abs() < 1e-3);
    app(&mut h).undo();
    app(&mut h).undo();
    assert!(!app(&mut h).open.as_ref().unwrap().pdf.is_dirty(), "three key presses are one step");
}

#[derive(Debug)]
struct Dropped(PathBuf);
impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn hover_file(h: &mut Ui, at: Pos2) {
    h.event(Event::PointerMoved(at));
    h.input_mut().hovered_files = vec![egui::HoveredFile { path: Some(fixture("chrome.pdf")), ..Default::default() }];
    h.step();
    h.input_mut().hovered_files = vec![egui::HoveredFile { path: Some(fixture("chrome.pdf")), ..Default::default() }];
    h.step();
}

fn drop_file(h: &mut Ui, at: Pos2, names: &[&str]) {
    hover_file(h, at);
    h.input_mut().hovered_files.clear();
    h.input_mut().dropped_files =
        names.iter().map(|n| Arc::new(Dropped(fixture(n))) as egui::DroppedFileHandle).collect();
    h.step();
    h.input_mut().dropped_files.clear();
    settle(h);
}

#[test]
fn pdf_dropped_on_the_page_list_is_inserted_there() {
    for (y, at) in [(96.0, 0), (366.0, 1), (736.0, 2)] {
        let mut h = start(Some("forms_and_clips.pdf"));
        let old = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
        hover_file(&mut h, Pos2::new(90.0, y));
        if at == 1 {
            shot(&mut h, "5_file_over_pages");
        }
        drop_file(&mut h, Pos2::new(90.0, y), &["chrome.pdf"]);
        let new = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
        assert_eq!(new.len(), 3);
        assert_eq!(new.iter().position(|p| !old.contains(p)), Some(at), "dropped at height {y}");
        assert!(lines(&mut h, at).contains(&"Quarterly report".into()));
        if at == 1 {
            shot(&mut h, "6_inserted");
        }
    }
}

#[test]
fn pages_are_reordered_by_dragging_and_deleted() {
    let mut h = start(Some("forms_and_clips.pdf"));
    let old = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    let path: Vec<Pos2> = (0..12).map(|i| Pos2::new(90.0, 186.0 + i as f32 * 45.0)).collect();
    drag(&mut h, Pos2::new(90.0, 176.0), &path);
    let new = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    assert_eq!(new, [old[1], old[0]]);
    h.key_press(Key::Delete);
    h.run_steps(3);
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), [old[1]]);
}

#[test]
fn edits_survive_saving_from_the_app() {
    let path = std::env::temp_dir().join(format!("rusticpdf-ui-{}.pdf", std::process::id()));
    let mut h = start(Some("chrome.pdf"));
    let (_, knob, _) = select_picture(&mut h);
    drag(&mut h, knob, &[knob + vec2(20.0, 0.0), knob + vec2(40.0, 5.0)]);
    let turned = angle(&mut h);
    assert!(app(&mut h).save_to(&path));
    let saved = Pdf::open_path(&path, &ENGINE).unwrap();
    let s = Scene::build(&saved, saved.pages()[0], &ENGINE.std_widths);
    std::fs::remove_file(&path).unwrap();
    assert!((s.angle(&Selection::Picture(0)) + turned).abs() < 1e-3 && turned > 5.0);
}

#[test]
fn unsaved_changes_are_not_lost_silently() {
    let mut h = start(Some("chrome.pdf"));
    select_picture(&mut h);
    app(&mut h).delete_selected();
    h.key_press_modifiers(Modifiers::COMMAND, Key::W);
    h.run_steps(3);
    shot(&mut h, "7_unsaved");
    assert_eq!(app(&mut h).open.as_ref().unwrap().path, fixture("chrome.pdf"));
    h.get_by_label("Don't save").click();
    h.run_steps(3);
    assert!(app(&mut h).open.is_none());
}

// ---- tabs ----------------------------------------------------------------

/// All open files, and the one in view.
fn tabs(h: &mut Ui) -> (Vec<PathBuf>, PathBuf) {
    let app = app(h);
    (app.open_paths(), app.open.as_ref().unwrap().path.clone())
}

fn open_second(h: &mut Ui, name: &str) {
    app(h).open_path(&fixture(name));
    settle(h);
}

fn go_to_tab(h: &mut Ui, number: Key) {
    h.key_press_modifiers(Modifiers::COMMAND, number);
    settle(h);
}

#[test]
fn every_file_has_a_tab_with_its_own_changes() {
    let (first, second) = (fixture("chrome.pdf"), fixture("forms_and_clips.pdf"));
    let both = vec![first.clone(), second.clone()];
    let mut h = start(Some("chrome.pdf"));
    let pictures = scene(&mut h, 0).pictures.len();
    select_picture(&mut h);
    app(&mut h).delete_selected();
    open_second(&mut h, "forms_and_clips.pdf");
    shot(&mut h, "tabs");
    assert_eq!(tabs(&mut h), (both.clone(), second.clone()));
    assert!(!dirty(&mut h) && page_count(&mut h) == 2);
    h.get_by_label("chrome.pdf").click();
    settle(&mut h);
    assert_eq!(tabs(&mut h), (both.clone(), first.clone()));
    assert!(dirty(&mut h) && scene(&mut h, 0).pictures.len() == pictures - 1);
    app(&mut h).undo();
    assert!(!dirty(&mut h) && scene(&mut h, 0).pictures.len() == pictures);
    h.key_press_modifiers(Modifiers::CTRL, Key::Tab);
    settle(&mut h);
    assert_eq!(tabs(&mut h).1, second);
    // A file that is open already does not get another tab.
    open_second(&mut h, "chrome.pdf");
    assert_eq!(tabs(&mut h), (both, first.clone()));
    h.get_by_label("Close forms_and_clips.pdf").click();
    settle(&mut h);
    assert_eq!(tabs(&mut h), (vec![first.clone()], first));
}

#[test]
fn a_tab_stays_where_it_was_scrolled() {
    let (mut h, pages) = open_blank("tab_scrolled", &[(595, 842); 30]);
    open_second(&mut h, "chrome.pdf");
    go_to_tab(&mut h, Key::Num1);
    type_page(&mut h, "20", Key::Enter);
    let top = |h: &mut Ui| app(h).page_rect(pages[19]).unwrap().top();
    let before = top(&mut h);
    go_to_tab(&mut h, Key::Num2);
    assert_eq!(app(&mut h).current_index(), 0);
    go_to_tab(&mut h, Key::Num1);
    assert_eq!(app(&mut h).current_index(), 19);
    let after = top(&mut h);
    assert!((after - before).abs() < 1.0, "{before} {after}");
}

/// Font, size and color of the last line with this text.
fn look_of(h: &mut Ui, text: &str) -> (String, i64, Option<[f32; 3]>) {
    let s = scene(h, 0);
    let line = lines(h, 0).iter().rposition(|l| l.contains(text)).unwrap();
    let run = &s.runs[s.lines[line].runs[0]];
    (s.fonts[run.font].name.clone(), (s.lines[line].size * 10.0).round() as i64, run.color)
}

#[test]
fn copied_text_keeps_its_look_unless_it_should_match() {
    let mut h = start(Some("chrome.pdf"));
    let title = word(&mut h, "Quarterly");
    click(&mut h, title);
    let old = look_of(&mut h, "Quarterly report");
    let text = copy(&mut h, false).unwrap();
    open_second(&mut h, "forms_and_clips.pdf");
    // The pointer is not on the page.
    h.event(Event::PointerMoved(Pos2::new(1100.0, 500.0)));
    h.step();
    h.event(Event::Paste(text.clone()));
    h.run_steps(4);
    assert_eq!(look_of(&mut h, "Quarterly report"), old);
    assert_eq!(selected_text(&mut h), ["Quarterly report"]);
    assert!(app(&mut h).message_text().unwrap().starts_with("Pasted with its original look."));
    shot(&mut h, "pasted_original");
    app(&mut h).undo();
    assert!(!dirty(&mut h), "one undo step");
    // With Shift, it looks like the other text there.
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    h.step();
    h.event(Event::Paste(text));
    h.run_steps(4);
    keys(&mut h, Key::Enter, 1);
    assert_ne!(look_of(&mut h, "Quarterly report"), old);
}

#[test]
fn text_copied_while_typing_keeps_its_look_only_on_an_empty_place() {
    let mut h = open_paragraph("paste_look", 0, &DIVIDED);
    // From one line into the next. The hyphen there is not a part of the text.
    let (from, to) = (word(&mut h, "some") - vec2(3.0, 0.0), word(&mut h, "that were") - vec2(3.0, 0.0));
    double_click(&mut h, from);
    drag(&mut h, from, &[from + vec2(20.0, 0.0), to]);
    let text = copy(&mut h, false).unwrap();
    keys(&mut h, Key::Escape, 2);
    let empty = word(&mut h, "Another") + vec2(0.0, 200.0);
    h.event(Event::PointerMoved(empty));
    h.step();
    h.event(Event::Paste(text.clone()));
    h.run_steps(4);
    assert_eq!(selected_text(&mut h), ["some state-", "ments"]);
    app(&mut h).undo();
    let into = word(&mut h, "Another") - vec2(3.0, 0.0);
    h.event(Event::PointerMoved(into));
    h.step();
    h.event(Event::Paste(text));
    h.run_steps(4);
    assert!(app(&mut h).message_text().unwrap().starts_with("Matched to the text here."));
    keys(&mut h, Key::Enter, 1);
    let now = trimmed(&mut h).join(" ");
    assert!(now.ends_with("some statements Another paragraph."), "{now}");
}

#[test]
fn text_and_pages_are_copied_into_another_tab() {
    let mut h = start(Some("chrome.pdf"));
    open_second(&mut h, "forms_and_clips.pdf");
    go_to_tab(&mut h, Key::Num1);
    let title = word(&mut h, "Quarterly");
    click(&mut h, title);
    let text = copy(&mut h, false).unwrap();
    go_to_tab(&mut h, Key::Num2);
    // Into the middle of the page, because the pointer is not on it.
    h.event(Event::PointerMoved(Pos2::new(1100.0, 500.0)));
    h.step();
    h.event(Event::Paste(text));
    h.run_steps(4);
    let now = lines(&mut h, 0);
    assert!(now.iter().any(|l| l.contains("Quarterly report")), "{now:#?}");

    // The page is copied the way it is now, although it is not saved.
    settle(&mut h);
    let first = thumb(&mut h, 1);
    click(&mut h, first);
    let marker = copy(&mut h, false).unwrap();
    assert_eq!(marker, "Page 1 of “forms_and_clips.pdf”");
    go_to_tab(&mut h, Key::Num1);
    h.event(Event::Paste(marker));
    settle(&mut h);
    shot(&mut h, "tabs_pasted_page");
    assert_eq!(page_count(&mut h), 2);
    assert_eq!(lines(&mut h, 1), now);
    app(&mut h).undo();
    assert!(page_count(&mut h) == 1 && !dirty(&mut h), "one undo step");
}

#[test]
fn copied_pages_become_a_new_document_in_an_empty_tab() {
    let mut h = start(Some("forms_and_clips.pdf"));
    let (send, state) = app(&mut h).connect_menu();
    let expected = lines(&mut h, 0);
    h.key_press_modifiers(Modifiers::COMMAND, Key::T);
    settle(&mut h);
    assert!(!state.borrow().allows(Command::Paste), "nothing was copied yet");
    go_to_tab(&mut h, Key::Num1);
    let first = thumb(&mut h, 1);
    click(&mut h, first);
    let marker = copy(&mut h, false).unwrap();
    go_to_tab(&mut h, Key::Num2);
    // On a Mac, the keys for it go through the menu.
    assert!(state.borrow().allows(Command::Paste));
    send.send(Command::Paste).unwrap();
    h.step();
    assert!(asks_to_paste(&h));
    h.event(Event::Paste(marker.clone()));
    settle(&mut h);
    shot(&mut h, "tabs_pasted_document");
    assert_eq!((page_count(&mut h), lines(&mut h, 0)), (1, expected.clone()));
    assert!(h.query_by_label("Untitled.pdf").is_some() && h.query_by_label("New tab").is_none());
    assert!(dirty(&mut h), "closing it asks first");
    assert_eq!(app(&mut h).open_paths(), [fixture("forms_and_clips.pdf")]);
    // Now that there is a file, they are added to it.
    h.event(Event::Paste(marker.clone()));
    settle(&mut h);
    assert_eq!(page_count(&mut h), 2);
    // It changes nothing in a file, so it also works while reading.
    h.key_press_modifiers(Modifiers::COMMAND, Key::E);
    settle(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::T);
    settle(&mut h);
    h.event(Event::Paste(marker));
    settle(&mut h);
    assert!(h.query_by_label("Untitled 2.pdf").is_some());
    assert_eq!((page_count(&mut h), lines(&mut h, 0)), (1, expected));
}

#[test]
fn a_new_tab_shows_the_start_page() {
    let (first, second) = (fixture("chrome.pdf"), fixture("forms_and_clips.pdf"));
    let mut h = start(Some("chrome.pdf"));
    h.get_by_label("Open a new tab").click();
    settle(&mut h);
    shot(&mut h, "tabs_start_page");
    assert!(app(&mut h).open.is_none() && h.query_by_label("Create blank document").is_some());
    // The next file takes its place.
    open_second(&mut h, "forms_and_clips.pdf");
    assert_eq!(tabs(&mut h), (vec![first.clone(), second.clone()], second));
    assert!(h.query_by_label("New tab").is_none());
    h.key_press_modifiers(Modifiers::COMMAND, Key::T);
    settle(&mut h);
    h.get_by_label("Close New tab").click();
    settle(&mut h);
    assert_eq!(tabs(&mut h).0.len(), 2);
    // Something always stays.
    for _ in 0..3 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::W);
        settle(&mut h);
    }
    assert!(app(&mut h).open.is_none() && h.query_by_label("New tab").is_some());
    open_second(&mut h, "chrome.pdf");
    assert_eq!(tabs(&mut h), (vec![first.clone()], first));
}

#[test]
fn a_blank_document_gets_its_place_when_it_is_saved() {
    let mut h = start(None);
    h.get_by_label("Create blank document").click();
    settle(&mut h);
    shot(&mut h, "blank_document");
    assert!(page_count(&mut h) == 1 && !dirty(&mut h), "nothing is lost yet");
    assert!(h.query_by_label("Untitled.pdf").is_some());
    h.key_press_modifiers(Modifiers::COMMAND, Key::N);
    settle(&mut h);
    assert!(h.query_by_label("Untitled.pdf").is_some() && h.query_by_label("Untitled 2.pdf").is_some());
    assert!(app(&mut h).open_paths().is_empty());
    let path = std::env::temp_dir().join(format!("rusticpdf-blank-{}.pdf", std::process::id()));
    assert!(app(&mut h).save_to(&path));
    assert_eq!(tabs(&mut h), (vec![path.clone()], path.clone()));
    let saved = Pdf::open_path(&path, &ENGINE).unwrap();
    std::fs::remove_file(&path).unwrap();
    let (width, height) = saved.page_box(saved.pages()[0]).size();
    assert!(saved.pages().len() == 1 && near(width, 595.28) && near(height, 841.89), "{width} {height}");
}

#[test]
fn quitting_asks_about_every_unsaved_file() {
    let mut h = start(Some("chrome.pdf"));
    select_picture(&mut h);
    app(&mut h).delete_selected();
    open_second(&mut h, "forms_and_clips.pdf");
    h.key_press_modifiers(Modifiers::COMMAND, Key::R);
    h.run_steps(3);
    let (send, _) = app(&mut h).connect_menu();
    send.send(Command::Quit).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Save changes to “forms_and_clips.pdf”?").is_some());
    h.get_by_label("Don't save").click();
    h.run_steps(3);
    assert!(h.query_by_label("Save changes to “chrome.pdf”?").is_some());
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    // The answer before was only for quitting.
    assert!(tabs(&mut h).0.len() == 2 && dirty(&mut h));
    h.key_press_modifiers(Modifiers::COMMAND, Key::W);
    h.run_steps(3);
    h.get_by_label("Don't save").click();
    h.run_steps(3);
    let left = fixture("forms_and_clips.pdf");
    assert_eq!(tabs(&mut h), (vec![left.clone()], left));
    assert!(dirty(&mut h));
}

#[test]
fn a_file_is_not_saved_over_one_in_another_tab() {
    let path = blank("tab_target", &[(595, 842)]);
    let mut h = start(Some("chrome.pdf"));
    app(&mut h).open_path(&path);
    go_to_tab(&mut h, Key::Num1);
    let before = std::fs::read(&path).unwrap();
    assert!(!app(&mut h).save_to(&path));
    assert!(app(&mut h).message_text().unwrap().contains("is open in another tab"));
    assert!(std::fs::read(&path).unwrap() == before);
    std::fs::remove_file(path).unwrap();
}

/// During a change the page may temporarily have fewer lines than before.
#[test]
fn text_can_be_pushed_off_the_page() {
    let mut h = start(Some("chrome.pdf"));
    let p = word(&mut h, "Serif");
    click(&mut h, p);
    let before = lines(&mut h, 0).len();
    app(&mut h).apply("Move", rusticpdf::geom::Affine::translate(0.0, 5000.0));
    // The panel is drawn while the change is still unfinished.
    h.run_steps(3);
    settle(&mut h);
    assert_eq!(lines(&mut h, 0).len(), before - 1);
    app(&mut h).undo();
    assert_eq!(lines(&mut h, 0).len(), before);
}

/// Click the rotation field in the panel and type a number, without Enter.
fn type_angle(h: &mut Ui, text: &str) {
    let field = h.get_all_by_role(egui::accesskit::Role::SpinButton).next().unwrap().rect().center();
    click(h, field);
    h.run_steps(2);
    h.event(Event::Text(text.into()));
    h.run_steps(2);
}

fn enter_button(h: &Ui) -> Pos2 {
    // Only the field being typed in has one.
    h.get_by_label("Enter").rect().center()
}

#[test]
fn enter_button_applies_the_typed_number() {
    let mut h = start(Some("chrome.pdf"));
    select_picture(&mut h);
    type_angle(&mut h, "30");
    assert!(angle(&mut h).abs() < 1e-3, "nothing happens while typing");
    shot(&mut h, "8_enter_button");
    let at = enter_button(&h);
    let field = h.get_all_by_role(egui::accesskit::Role::SpinButton).next().unwrap().rect();
    click(&mut h, at);
    h.run_steps(3);
    // The same click must not start typing again.
    assert!(h.query_by_label("Enter").is_none());
    let whole = h.get_all_by_role(egui::accesskit::Role::SpinButton).next().unwrap().rect();
    assert!(whole.contains(at) && whole.width() > field.width(), "the button is inside the field");
    shot(&mut h, "8b_after_enter");
    assert!((angle(&mut h) - 30.0).abs() < 1e-3, "{}", angle(&mut h));
    // Again, holding the button down for a while.
    type_angle(&mut h, "40");
    button(&mut h, at, true, Modifiers::NONE);
    h.run_steps(20);
    button(&mut h, at, false, Modifiers::NONE);
    h.run_steps(3);
    assert!((angle(&mut h) - 40.0).abs() < 1e-3 && h.query_by_label("Enter").is_none());
    app(&mut h).undo();
    app(&mut h).undo();
    assert!(!dirty(&mut h), "one undo step");

    // The same works in the other sections: twice the width.
    let before = scene(&mut h, 0).pictures[0].matrix;
    select_picture(&mut h);
    let width = h.get_all_by_role(egui::accesskit::Role::SpinButton).nth(3).unwrap().rect().center();
    click(&mut h, width);
    h.run_steps(2);
    let size = (before.a * before.a + before.b * before.b).sqrt();
    let unit = scene(&mut h, 0).quad(&Selection::Picture(0));
    let points = (unit[1].0 - unit[0].0).hypot(unit[1].1 - unit[0].1);
    h.event(Event::Text(format!("{}", points * 2.0)));
    h.run_steps(2);
    let at = enter_button(&h);
    click(&mut h, at);
    h.run_steps(3);
    let after = scene(&mut h, 0).pictures[0].matrix;
    assert!(((after.a * after.a + after.b * after.b).sqrt() / size - 2.0).abs() < 1e-3);
}

#[test]
fn typed_number_belongs_to_the_element_it_was_typed_for() {
    let mut h = start(Some("chrome.pdf"));
    let title = word(&mut h, "Quarterly");
    let other = word(&mut h, "AVATAR");
    let turns = |h: &mut Ui| -> Vec<f64> {
        let s = scene(h, 0);
        s.lines.iter().enumerate().map(|(line, l)| s.angle(&Selection::Text { line, units: 0..l.units.len() })).collect()
    };
    let count = turns(&mut h).iter().filter(|a| a.abs() > 1.0).count();
    assert_eq!(count, 0);
    click(&mut h, title);
    type_angle(&mut h, "20");
    // Drag another line away without pressing Enter first.
    drag(&mut h, other, &[other + vec2(10.0, 10.0), other + vec2(20.0, 40.0)]);
    h.run_steps(3);
    let turned: Vec<f64> = turns(&mut h).into_iter().filter(|a| a.abs() > 1.0).collect();
    assert!(turned.iter().all(|a| (a + 20.0).abs() < 1e-2) && !turned.is_empty(), "{turned:?}");
    let s = scene(&mut h, 0);
    let text = |i: usize| s.text(i, 0..s.lines[i].units.len());
    for (i, a) in turns(&mut h).iter().enumerate() {
        assert_eq!(a.abs() > 1.0, text(i).contains("Quarterly"), "{} turned by {a}", text(i));
    }
}

#[test]
fn long_numbers_do_not_change_the_layout() {
    let mut h = start(Some("chrome.pdf"));
    let fields = |h: &Ui| {
        h.get_all_by_role(egui::accesskit::Role::SpinButton).map(|b| b.rect()).collect::<Vec<_>>()
    };
    let zoom = |h: &mut Ui| {
        let page = scene(h, 0).page;
        app(h).screen_pos(page, (100.0, 0.0)).unwrap().x - app(h).screen_pos(page, (0.0, 0.0)).unwrap().x
    };
    let before = zoom(&mut h);
    select_picture(&mut h);
    let at = fields(&h);
    assert_eq!(at.len(), 5);
    // Typed as a position, then really applied as a width: the picture grows to
    // the right and stays on the page.
    for (nth, text, key) in [(1, "-12345.67", Key::Escape), (3, "12345.67", Key::Enter)] {
        let field = h.get_all_by_role(egui::accesskit::Role::SpinButton).nth(nth).unwrap().rect().center();
        click(&mut h, field);
        h.run_steps(2);
        h.event(Event::Text(text.into()));
        h.run_steps(2);
        assert_eq!(zoom(&mut h), before, "the panel pushed the page aside while typing");
        shot(&mut h, &format!("10_typing_{nth}"));
        assert!(at[nth].contains_rect(h.get_by_label("Enter").rect()), "the button is not inside the field");
        h.key_press(key);
        h.run_steps(4);
    }
    assert!(dirty(&mut h));
    shot(&mut h, "10_long_numbers");
    assert_eq!(zoom(&mut h), before, "the panel pushed the page aside");
    assert_eq!(fields(&h), at);
}

#[test]
fn enter_key_in_a_number_field_does_not_start_text_editing() {
    let mut h = start(Some("chrome.pdf"));
    let title = word(&mut h, "Quarterly");
    click(&mut h, title);
    type_angle(&mut h, "20");
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(h.query_by_label("Editing text").is_none());
    assert!(dirty(&mut h));
}

#[test]
fn panel_stays_closed_after_a_restart() {
    let path = std::env::temp_dir().join(format!("rusticpdf-settings-{}/settings.txt", std::process::id()));
    let open = || start_with(Some("chrome.pdf"), || Settings::load_from(path.clone()));
    let mut h = open();
    assert!(h.query_by_label("Nothing selected").is_some(), "open unless the user closed it");
    let at = h.get_by_label("Hide this panel").rect().center();
    let open_width = app(&mut h).page_area().width();
    click(&mut h, at);
    h.run_steps(3);
    let moving = app(&mut h).page_area().width();
    settle(&mut h);
    assert!(open_width < moving && moving < app(&mut h).page_area().width(), "it does not jump");
    assert!(h.query_by_label("Nothing selected").is_none());
    shot(&mut h, "9_panel_closed");

    let mut h = open();
    assert!(h.query_by_label("Nothing selected").is_none(), "still closed");
    // Everything on the page works without the panel.
    select_picture(&mut h);
    // The button is in the same place.
    click(&mut h, at);
    settle(&mut h);
    assert!(h.query_by_label("Picture").is_some());

    let h = open();
    assert!(h.query_by_label("Nothing selected").is_some(), "open again");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn window_goes_back_only_to_a_good_place() {
    let rect = |x, y, w, h| egui::Rect::from_min_size(Pos2::new(x, y), vec2(w, h));
    let screen = |x, w, h, scale| Screen { area: rect(x, 0.0, w, h), scale };
    let (main, second) = (screen(0.0, 1512.0, 982.0, 2.0), screen(1512.0, 1920.0, 1080.0, 1.0));
    let at = |x, y, on| {
        let spot = Some((rect(x, y, 1000.0, 728.0), on));
        WindowPlace { size: vec2(1000.0, 700.0), maximized: false, spot }
    };
    assert!(at(100.0, 50.0, main).fits(&[main]));
    assert!(at(100.0, 50.0, main).fits(&[main, second]), "another screen does not matter");
    assert!(at(1100.0, 50.0, main).fits(&[main, second]), "on both screens");
    // The screen is gone, or has another size or scale.
    assert!(!at(1600.0, 50.0, second).fits(&[main]));
    assert!(!at(100.0, 50.0, main).fits(&[screen(0.0, 1280.0, 800.0, 2.0)]));
    assert!(!at(100.0, 50.0, main).fits(&[screen(0.0, 1512.0, 982.0, 1.0)]));
    assert!(!at(100.0, 50.0, main).fits(&[]));
    // A bit over the edge is fine, but not most of it or the title bar.
    assert!(at(-300.0, 50.0, main).fits(&[main]));
    assert!(!at(-600.0, 50.0, main).fits(&[main]));
    assert!(!at(100.0, 700.0, main).fits(&[main]));
    assert!(!at(100.0, -40.0, main).fits(&[main]));
    // Without a position, there only has to be enough room.
    let anywhere = WindowPlace { spot: None, ..at(0.0, 0.0, main) };
    assert!(anywhere.fits(&[second]) && !anywhere.fits(&[main]) && !anywhere.fits(&[]));
}

#[test]
fn place_of_the_window_is_remembered() {
    let path = std::env::temp_dir().join(format!("rusticpdf-window-{}/settings.txt", std::process::id()));
    let load = || Settings::load_from(path.clone());
    let area = |x, y, w, h| egui::Rect::from_min_size(Pos2::new(x, y), vec2(w, h));
    let on = Screen { area: area(-1920.0, 0.0, 1920.0, 1080.0), scale: 1.25 };
    let spot = Some((area(-1800.0, 40.5, 1251.0, 906.0), on));
    let mut place = WindowPlace { size: vec2(1000.8, 700.0), maximized: true, spot };
    let mut closed = load();
    assert!(closed.window.is_none());
    for spot in [place.spot, None] {
        place.spot = spot;
        closed.window = Some(place);
        // Changed in another window in the meantime.
        let mut other = load();
        other.panel_open = false;
        other.save();
        closed.save_window();
        assert_eq!(load().window, Some(place));
        assert!(!load().panel_open);
    }
    for broken in ["", "1000", "1000 NaN 0", "1000 700 0 5"] {
        std::fs::write(&path, format!("panel=closed\nwindow={broken}\n")).unwrap();
        assert!(load().window.is_none() && !load().panel_open);
    }
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn typed_number_is_applied_by_a_click_elsewhere() {
    let mut h = start(Some("chrome.pdf"));
    select_picture(&mut h);
    type_angle(&mut h, "30");
    assert!(angle(&mut h).abs() < 1e-3, "nothing happens while typing");
    // An empty spot on the page.
    let page = scene(&mut h, 0).page;
    let empty = app(&mut h).screen_pos(page, (450.0, 500.0)).unwrap();
    click(&mut h, empty);
    h.run_steps(3);
    assert!((angle(&mut h) - 30.0).abs() < 1e-3, "{}", angle(&mut h));
}

/// Distance of a page's middle from the middle of the view.
fn off_center(h: &mut Ui, page: usize) -> Vec2 {
    let id = app(h).open.as_ref().unwrap().pdf.pages()[page];
    app(h).page_rect(id).unwrap().center() - app(h).page_area().center()
}

/// Empty pages of the given sizes.
fn blank(name: &str, sizes: &[(i32, i32)]) -> PathBuf {
    let kids: String = (0..sizes.len()).map(|i| format!("{} 0 R ", i + 3)).collect();
    let mut objects =
        vec!["<</Type/Catalog/Pages 2 0 R>>".into(), format!("<</Type/Pages/Kids[{kids}]/Count {}>>", sizes.len())];
    objects.extend(sizes.iter().map(|(w, h)| format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {w} {h}]>>")));
    let (mut out, mut table) = (String::from("%PDF-1.7\n"), String::from("0000000000 65535 f \n"));
    for (i, o) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
    }
    let (n, start) = (objects.len() + 1, out.len());
    out += &format!("xref\n0 {n}\n{table}trailer<</Size {n}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF");
    let path = std::env::temp_dir().join(format!("rusticpdf-{name}-{}.pdf", std::process::id()));
    std::fs::write(&path, out).unwrap();
    path
}

fn wheel(h: &mut Ui, y: f32) {
    scroll(h, vec2(0.0, y));
}

fn scroll(h: &mut Ui, delta: Vec2) {
    let at = app(h).page_area().center();
    h.event(Event::PointerMoved(at));
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta,
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
    h.run_steps(30);
}

#[test]
fn pages_are_shown_pixel_by_pixel() {
    let mut h = start(Some("chrome.pdf"));
    // Between two pixels.
    scroll(&mut h, vec2(0.0, -7.3));
    h.event(Event::PointerGone);
    settle(&mut h);
    let shot = h.render().unwrap();
    let k = h.ctx.pixels_per_point();
    let pdf = &app(&mut h).open.as_ref().unwrap().pdf;
    let id = pdf.pages()[0];
    let bytes = pdf.single_page(id);
    let rect = app(&mut h).page_rect(id).unwrap() * k;
    let area = app(&mut h).page_area().shrink(24.0) * k;
    let size = rect.size().round();
    let view = View { page_px: size.into(), origin: [0.0; 2], size: [size.x as u32, size.y as u32] };
    let (send, page) = std::sync::mpsc::channel();
    ENGINE.spawn(move |p| send.send(p.render(&bytes, 0, view)).unwrap());
    let page = page.recv().unwrap().unwrap();
    let corner = rect.min.round();
    let mut compared = 0;
    for (i, drawn) in page.rgba.as_chunks::<4>().0.iter().enumerate() {
        let at = corner + vec2((i as u32 % view.size[0]) as f32, (i as u32 / view.size[0]) as f32);
        if area.contains(at) && drawn[..3].iter().any(|v| *v < 250) {
            let shown = shot.get_pixel(at.x as u32, at.y as u32).0;
            assert!((0..3).all(|c| shown[c].abs_diff(drawn[c]) <= 3), "{shown:?} instead of {drawn:?} at {at}");
            compared += 1;
        }
    }
    assert!(compared > 1000);
}

#[test]
fn pages_are_in_the_middle_after_opening() {
    let mut h = start(None);
    // One page wider than the others used to push them to the right.
    let mixed = blank("mixed", &[(595, 842), (1191, 842), (595, 842)]);
    app(&mut h).open_path(&mixed);
    settle(&mut h);
    shot(&mut h, "11_mixed_pages");
    let first = app(&mut h).open.as_ref().unwrap().pdf.pages()[0];
    assert!(off_center(&mut h, 0).x.abs() < 1.0, "{:?}", off_center(&mut h, 0));
    let top = app(&mut h).page_rect(first).unwrap().top() - app(&mut h).page_area().top();
    assert!((top - 28.0).abs() < 1.0, "starts at the top: {top}");
    // Every page is in the middle on the way down, and the view comes to rest.
    for _ in 0..12 {
        wheel(&mut h, -200.0);
        let i = app(&mut h).current_index();
        let at = off_center(&mut h, i);
        assert!(at.x.abs() < 1.0, "page {i}: {at:?}");
        h.step();
        assert_eq!((app(&mut h).current_index(), off_center(&mut h, i)), (i, at), "the view flickers");
    }
    assert_eq!(app(&mut h).current_index(), 2);
    // A page lower than the window is in the middle of it.
    let wide = blank("wide", &[(842, 595)]);
    app(&mut h).open_path(&wide);
    settle(&mut h);
    shot(&mut h, "12_wide_page");
    assert!(off_center(&mut h, 0).length() < 1.0, "{:?}", off_center(&mut h, 0));
    for _ in 0..3 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Minus);
        h.run_steps(3);
        assert!(off_center(&mut h, 0).length() < 1.0, "{:?}", off_center(&mut h, 0));
    }
    std::fs::remove_file(mixed).unwrap();
    std::fs::remove_file(wide).unwrap();
}

#[test]
fn a_wider_inserted_page_does_not_push_the_others_aside() {
    let wide = blank("insert", &[(1191, 842)]);
    for zoom_in in [false, true] {
        let mut h = start(Some("chrome.pdf"));
        if zoom_in {
            h.key_press_modifiers(Modifiers::COMMAND, Key::Plus);
            h.run_steps(3);
        }
        assert!(off_center(&mut h, 0).x.abs() < 1.0);
        app(&mut h).insert_files(std::slice::from_ref(&wide), 1);
        settle(&mut h);
        // Back up from the new page.
        for _ in 0..12 {
            wheel(&mut h, 300.0);
        }
        assert_eq!(app(&mut h).current_index(), 0);
        assert!(off_center(&mut h, 0).x.abs() < 1.0, "{:?}", off_center(&mut h, 0));
    }
    std::fs::remove_file(wide).unwrap();
}

#[test]
fn printing_shows_the_dialog_with_the_edited_document() {
    static PRINTED: std::sync::Mutex<Vec<(Vec<u8>, String)>> = std::sync::Mutex::new(vec![]);
    let mut h = start(Some("chrome.pdf"));
    app(&mut h).print_dialog = |pdf, title| {
        PRINTED.lock().unwrap().push((pdf.to_vec(), title.into()));
        Ok(())
    };
    // Text that is still being typed is printed, too.
    app(&mut h).granularity = Granularity::Word;
    let p = word(&mut h, "brown");
    double_click(&mut h, p);
    h.event(Event::Text("red".into()));
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::CTRL, Key::P);
    h.run_steps(3);
    h.get_by_label("Print…").click();
    h.run_steps(3);
    shot(&mut h, "13_print_button");
    let printed = std::mem::take(&mut *PRINTED.lock().unwrap());
    assert_eq!(printed.len(), 3, "⌘P, Ctrl+P and the button");
    for (pdf, title) in &printed {
        assert_eq!(title, "chrome.pdf");
        let pdf = Pdf::open(pdf, &ENGINE).unwrap();
        let s = Scene::build(&pdf, pdf.pages()[0], &ENGINE.std_widths);
        assert!((0..s.lines.len()).any(|i| s.text(i, 0..s.lines[i].units.len()).contains("quick red fox")));
    }
    app(&mut h).print_dialog = |_, _| anyhow::bail!("No printer");
    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    h.run_steps(3);
    assert_eq!(app(&mut h).message_text(), Some("No printer"));
}

fn granularity_list<'b>(h: &'b Ui) -> egui_kittest::Node<'b> {
    h.get_by_role(egui::accesskit::Role::ComboBox)
}

#[test]
fn granularity_is_chosen_from_a_list() {
    let mut h = start(Some("chrome.pdf"));
    assert_eq!(granularity_list(&h).value().as_deref(), Some("Line"));
    // Letters selected by a click on "brown".
    let selected = |h: &mut Ui| {
        let p = word(h, "brown");
        click(h, p);
        h.run_steps(3);
        match app(h).selected.as_ref().map(|s| s.sel.clone()) {
            Some(Selection::Text { units, .. }) => units.len(),
            other => panic!("{other:?}"),
        }
    };
    assert!(selected(&mut h) > 20);
    for (name, letters) in [("Letter", 1), ("Word", 5)] {
        granularity_list(&h).click();
        h.run_steps(4);
        shot(&mut h, &format!("19_granularity_{name}"));
        h.get_by_label(name).click();
        h.run_steps(4);
        assert_eq!(granularity_list(&h).value().as_deref(), Some(name));
        assert!(h.query_by_label("Letter").is_none(), "the list is closed again");
        assert_eq!(selected(&mut h), letters);
    }
    granularity_list(&h).click();
    h.run_steps(4);
    h.get_by_label("Paragraph").click();
    h.run_steps(4);
    let p = word(&mut h, "brown");
    click(&mut h, p);
    assert!(matches!(app(&mut h).selected.as_ref().unwrap().sel, Selection::Paragraph(_)));
}

#[test]
fn toolbar_fits_into_small_windows() {
    // The toolbar has to make room for long page numbers.
    for pages in [30, 249, 1200] {
        let file = blank("long", &vec![(595, 842); pages]);
        let mut h = start(None);
        app(&mut h).open_path(&file);
        std::fs::remove_file(file).unwrap();
        for width in (825..1400).step_by(5).map(|w| w as f32) {
            h.set_size(vec2(width, 480.0));
            h.run_steps(4);
            // The last button on the left and the first one on the right.
            let (left, right) = (h.get_by_label("OCR").rect().right(), h.get_by_label("Find").rect().left());
            assert!(left + 2.0 < right, "{pages} pages, {width}: {left} {right}");
            // The link never shrinks to its icon, and the page number never disappears.
            assert!(h.get_by_label("detailed-charts.com").rect().width() > 100.0, "{width}");
            h.get_by_label("Page number");
        }
        h.set_size(vec2(1240.0, 896.0));
        shot(&mut h, &format!("36_toolbar_{pages}_pages"));
    }
}

fn type_page(h: &mut Ui, number: &str, key: Key) {
    type_in_toolbar(h, "Page number", number, key);
}

/// Click a number in the toolbar, type another one and press a key.
fn type_in_toolbar(h: &mut Ui, name: &str, number: &str, key: Key) {
    let field = h.get_by_label(name).rect().center();
    click(h, field);
    h.run_steps(2);
    h.event(Event::Text(number.into()));
    h.run_steps(2);
    h.key_press(key);
    settle(h);
}

#[test]
fn a_typed_page_number_goes_to_that_page() {
    let file = blank("go_to", &[(595, 842); 30]);
    let mut h = start(None);
    app(&mut h).open_path(&file);
    std::fs::remove_file(file).unwrap();
    settle(&mut h);
    let shown = |h: &Ui| h.get_by_label("Page number").value().unwrap();
    assert_eq!(shown(&h), "1");
    type_page(&mut h, "20", Key::Enter);
    shot(&mut h, "33_page_number");
    assert_eq!((app(&mut h).current_index(), shown(&h)), (19, "20".into()));
    let page = app(&mut h).open.as_ref().unwrap().pdf.pages()[19];
    let top = app(&mut h).page_rect(page).unwrap().top() - app(&mut h).page_area().top();
    assert!((0.0..40.0).contains(&top), "the page starts at the top: {top}");
    // Esc, a click elsewhere and letters change nothing.
    type_page(&mut h, "3", Key::Escape);
    assert_eq!((app(&mut h).current_index(), shown(&h)), (19, "20".into()));
    let field = h.get_by_label("Page number").rect().center();
    click(&mut h, field);
    h.event(Event::Text("5".into()));
    h.run_steps(2);
    shot(&mut h, "34_page_number_typed");
    assert_eq!(shown(&h), "5");
    let empty = app(&mut h).page_area().center();
    click(&mut h, empty);
    h.run_steps(3);
    assert_eq!((app(&mut h).current_index(), shown(&h)), (19, "20".into()));
    type_page(&mut h, "x", Key::Enter);
    assert_eq!(app(&mut h).current_index(), 19);
    // The last page counts as the one in view even if others are above it.
    for _ in 0..6 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Minus);
        h.run_steps(3);
    }
    for (typed, index) in [("99", 29), ("28", 27), ("0", 0), ("2", 1)] {
        type_page(&mut h, typed, Key::Enter);
        assert_eq!((app(&mut h).current_index(), shown(&h)), (index, (index + 1).to_string()));
    }
    // Until the user moves.
    type_page(&mut h, "30", Key::Enter);
    let middle = app(&mut h).page_area().center();
    h.event(Event::PointerMoved(middle));
    wheel(&mut h, 600.0);
    assert!(app(&mut h).current_index() < 28);
}

#[test]
fn a_typed_zoom_is_applied() {
    let mut h = start(Some("chrome.pdf"));
    let shown = |h: &Ui| h.get_by_label("Zoom").value().unwrap();
    // Screen points per PDF point.
    let zoom = |h: &mut Ui| {
        let pdf = &app(h).open.as_ref().unwrap().pdf;
        let page = pdf.pages()[0];
        let width = pdf.page_box(page).size().0 as f32;
        app(h).page_rect(page).unwrap().width() / width
    };
    let fitted = (shown(&h), zoom(&mut h));
    // Enter alone, Esc and letters keep the page fitted.
    let field = h.get_by_label("Zoom").rect().center();
    click(&mut h, field);
    h.key_press(Key::Enter);
    h.run_steps(3);
    type_in_toolbar(&mut h, "Zoom", "50", Key::Escape);
    type_in_toolbar(&mut h, "Zoom", "x", Key::Enter);
    assert_eq!((shown(&h), zoom(&mut h)), fitted);
    let cases = [("50", "50 %", 0.5), ("150%", "150 %", 1.5), ("62,5", "62 %", 0.625), ("5", "10 %", 0.1), ("9999", "1600 %", 16.0)];
    for (typed, text, wanted) in cases {
        type_in_toolbar(&mut h, "Zoom", typed, Key::Enter);
        assert_eq!(shown(&h), text);
        let zoom = zoom(&mut h);
        assert!((zoom / wanted - 1.0).abs() < 0.01, "{typed}: {zoom}");
    }
    shot(&mut h, "35_zoom_typed");
    // From one field right into the other and back.
    click(&mut h, field);
    h.event(Event::Text("70".into()));
    h.run_steps(2);
    type_page(&mut h, "1", Key::Enter);
    assert_eq!(shown(&h), "1600 %");
    let page = h.get_by_label("Page number").rect().center();
    click(&mut h, page);
    h.run_steps(2);
    type_in_toolbar(&mut h, "Zoom", "80", Key::Enter);
    assert_eq!(shown(&h), "80 %");
}

#[test]
fn typing_a_page_number_leaves_the_page_alone() {
    let mut h = start(Some("chrome.pdf"));
    let before = lines(&mut h, 0);
    let p = word(&mut h, "brown");
    click(&mut h, p);
    let selected = app(&mut h).selected.clone();
    assert!(selected.is_some());
    // Neither key is for the selected text.
    for key in [Key::Backspace, Key::Escape, Key::Enter] {
        type_page(&mut h, "1", key);
        assert_eq!(app(&mut h).selected, selected, "{key:?}");
        h.run_steps(3);
    }
    // Text that is being typed is finished first.
    click_twice(&mut h, p);
    h.event(Event::Text("!".into()));
    h.run_steps(2);
    type_page(&mut h, "1", Key::Enter);
    let after = lines(&mut h, 0);
    assert_ne!(after, before, "what was typed stays");
    assert!(app(&mut h).open.as_ref().unwrap().pdf.is_dirty());
    assert!(after.iter().all(|l| !l.contains("!1") && !l.contains("1!")), "{after:?}");
}

fn page_count(h: &mut Ui) -> usize {
    app(h).open.as_ref().unwrap().pdf.pages().len()
}

fn right_click(h: &mut Ui, pos: Pos2) {
    h.event(Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
}

#[test]
fn pages_are_deleted_with_a_right_click() {
    let file = blank("menu", &[(595, 842), (842, 595), (595, 595), (300, 842)]);
    let mut h = start(None);
    app(&mut h).open_path(&file);
    settle(&mut h);
    let old = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    // Only the page under the pointer, not the one in view.
    let second = Pos2::new(90.0, 366.0);
    right_click(&mut h, second);
    shot(&mut h, "14_page_menu");
    h.get_by_label("Delete page").click();
    h.run_steps(4);
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), [old[0], old[2], old[3]]);
    assert!(h.query_by_label("Delete page").is_none(), "the menu is closed");
    app(&mut h).undo();
    h.run_steps(3);
    assert_eq!(page_count(&mut h), 4);
    // Several selected pages at once.
    click(&mut h, Pos2::new(90.0, 176.0));
    h.event(Event::PointerMoved(second));
    h.step();
    button(&mut h, second, true, Modifiers::COMMAND);
    button(&mut h, second, false, Modifiers::COMMAND);
    right_click(&mut h, second);
    h.get_by_label("Delete 2 pages").click();
    h.run_steps(4);
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), [old[2], old[3]]);
    // Clicking elsewhere only closes the menu.
    right_click(&mut h, Pos2::new(90.0, 176.0));
    let empty = app(&mut h).page_area().center();
    click(&mut h, empty);
    h.run_steps(3);
    assert!(h.query_by_label("Delete page").is_none());
    assert_eq!(page_count(&mut h), 2);
    // The last page has to stay.
    right_click(&mut h, Pos2::new(90.0, 176.0));
    h.get_by_label("Delete page").click();
    h.run_steps(4);
    assert_eq!(page_count(&mut h), 1);
    right_click(&mut h, Pos2::new(90.0, 176.0));
    h.get_by_label("Delete page").click();
    h.run_steps(4);
    assert_eq!(page_count(&mut h), 1);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn empty_pages_are_added_with_a_right_click() {
    let file = blank("add_page", &[(595, 842), (842, 595), (300, 842)]);
    let mut h = start(None);
    app(&mut h).open_path(&file);
    settle(&mut h);
    let old = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    right_click(&mut h, Pos2::new(90.0, 366.0));
    shot(&mut h, "31_add_page");
    h.get_by_label("Add empty page").click();
    h.run_steps(4);
    h.get_by_label("Same size as this page").click();
    settle(&mut h);
    shot(&mut h, "32_page_added");
    assert!(h.query_by_label("Add empty page").is_none(), "the menu is closed");
    let pdf = &app(&mut h).open.as_ref().unwrap().pdf;
    let new = pdf.pages()[2];
    assert_eq!(pdf.pages(), [old[0], old[1], new, old[2]], "right after the clicked page");
    assert_eq!(pdf.page_box(new), pdf.page_box(old[1]));
    assert_eq!(pdf.undo_label(), Some("Add page"));
    app(&mut h).undo();
    settle(&mut h);
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), old);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn empty_pages_are_added_with_the_button_below_the_list() {
    let (mut h, old) = open_blank("new_page", &[(595, 842), (842, 595), (300, 842)]);
    let second = thumb(&mut h, 2);
    click(&mut h, second);
    settle(&mut h);
    let buttons = ["Add PDF…", "New page", "Delete the selected pages"];
    let places = buttons.map(|b| h.get_by_label(b).rect());
    assert!(places.windows(2).all(|p| p[0].right() <= p[1].left()), "side by side: {places:?}");
    let add = |h: &mut Ui, size: &str| {
        h.get_by_label("New page").click();
        h.run_steps(4);
        shot(h, "33_page_sizes");
        h.get_by_label(size).click();
        settle(h);
        assert!(h.query_by_label(size).is_none(), "the menu is closed");
    };
    add(&mut h, "Same size as this page");
    shot(&mut h, "33_new_page");
    let current = app(&mut h).current_index();
    let pdf = &app(&mut h).open.as_ref().unwrap().pdf;
    let new = pdf.pages()[2];
    assert_eq!(pdf.pages(), [old[0], old[1], new, old[2]], "right after the page in view");
    assert_eq!(pdf.page_box(new), pdf.page_box(old[1]));
    assert_eq!(current, 2, "the new page is in view");
    add(&mut h, "A5");
    let pdf = &app(&mut h).open.as_ref().unwrap().pdf;
    assert_eq!((pdf.pages().len(), pdf.page_box(pdf.pages()[3]).size()), (5, (419.53, 595.28)));

    // As narrow as the list gets.
    let edge = Pos2::new(app(&mut h).page_area().left() - 1.0, 400.0);
    let path: Vec<Pos2> = (1..=10).map(|i| edge - vec2(15.0, 0.0) * i as f32).collect();
    drag(&mut h, edge, &path);
    settle(&mut h);
    shot(&mut h, "34_narrow_list");
    let list = app(&mut h).page_area().left();
    assert!(list < 140.0, "the list is narrow: {list}");
    let places = buttons.map(|b| h.get_by_label(b).rect());
    assert!(places.windows(2).all(|p| p[0].right() <= p[1].left()), "side by side: {places:?}");
    assert!(places[2].right() <= list);
}

#[test]
fn a_message_says_once_that_old_changes_cannot_be_undone() {
    let (mut h, pages) = open_blank("limit", &[(300, 200), (300, 200)]);
    let turn = |h: &mut Ui, times: usize| {
        let pdf = &mut app(h).open.as_mut().unwrap().pdf;
        for _ in 0..times {
            pdf.rotate_pages(&pages.iter().copied().collect(), 90);
            assert!(pdf.commit("turn"));
        }
        settle(h);
    };
    let is_shown = |h: &mut Ui| app(h).message_text().is_some_and(|m| m.starts_with("You can undo the last 200 changes."));
    turn(&mut h, 200);
    assert!(!is_shown(&mut h));
    turn(&mut h, 1);
    assert!(is_shown(&mut h));
    let end = h.ctx.input(|i| i.time) + 6.0;
    while h.ctx.input(|i| i.time) < end {
        h.step();
    }
    turn(&mut h, 1);
    assert!(!is_shown(&mut h));
}

#[test]
fn a_page_that_is_undone_is_no_longer_selected() {
    use egui_kittest::kittest::NodeT;
    let (mut h, old) = open_blank("undone_page", &[(595, 842)]);
    for by_history in [false, true] {
        h.get_by_label("New page").click();
        h.run_steps(4);
        h.get_by_label("A5").click();
        settle(&mut h);
        let can_delete = |h: &mut Ui| !h.get_by_label("Delete the selected pages").accesskit_node().is_disabled();
        assert!(page_count(&mut h) == 2 && can_delete(&mut h));
        if by_history {
            app(&mut h).go_to_change(0);
        } else {
            app(&mut h).undo();
        }
        settle(&mut h);
        assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), old);
        assert!(!can_delete(&mut h), "there is nothing to delete");
    }
}

#[test]
fn an_empty_page_can_have_any_size() {
    let (mut h, old) = open_blank("custom_size", &[(595, 842), (300, 842)]);
    let ask = |h: &mut Ui| {
        h.get_by_label("New page").click();
        h.run_steps(4);
        h.get_by_label("Custom size…").click();
        settle(h);
    };
    ask(&mut h);
    shot(&mut h, "35_custom_size");
    // What is filled in gets replaced.
    h.event(Event::Text("160".into()));
    h.run_steps(2);
    keys(&mut h, Key::Tab, 1);
    h.event(Event::Text("90,5".into()));
    h.run_steps(2);
    keys(&mut h, Key::Enter, 1);
    settle(&mut h);
    assert!(h.query_by_label("Add page").is_none(), "the window is closed");
    let pdf = &app(&mut h).open.as_ref().unwrap().pdf;
    let new = pdf.pages()[1];
    assert_eq!(pdf.pages(), [old[0], new, old[1]]);
    assert_eq!(pdf.page_box(new).size(), (453.54, 256.54));
    // The size of the page in view is filled in, and stays the same in another unit.
    ask(&mut h);
    h.get_by_label("pt").click();
    settle(&mut h);
    h.get_by_label("Add page").click();
    settle(&mut h);
    let pdf = &app(&mut h).open.as_ref().unwrap().pdf;
    assert_eq!((pdf.pages().len(), pdf.page_box(pdf.pages()[2])), (4, pdf.page_box(new)));
    ask(&mut h);
    h.get_by_label("Cancel").click();
    settle(&mut h);
    assert_eq!(page_count(&mut h), 4);
}

/// Where the numbers below the pages in the list are, by page.
fn page_labels(h: &mut Ui) -> std::collections::BTreeMap<usize, Pos2> {
    let label = |s: &egui::epaint::ClippedShape| match &s.shape {
        egui::Shape::Text(t) if t.pos.x < 180.0 && s.clip_rect.contains(t.pos) => Some((t.galley.text().parse().ok()?, t.pos)),
        _ => None,
    };
    h.output().shapes.iter().filter_map(label).collect()
}

/// A point on a page in the list, counted from 1.
fn thumb(h: &mut Ui, number: usize) -> Pos2 {
    page_labels(h)[&number] - vec2(0.0, 20.0)
}

fn click_with(h: &mut Ui, pos: Pos2, modifiers: Modifiers) {
    h.event(Event::PointerMoved(pos));
    h.step();
    button(h, pos, true, modifiers);
    button(h, pos, false, modifiers);
    h.event_modifiers(Event::PointerMoved(pos), Modifiers::NONE);
    h.run_steps(2);
}

fn open_blank<'a>(name: &str, sizes: &[(i32, i32)]) -> (Ui<'a>, Vec<lopdf::ObjectId>) {
    let mut h = open_page(blank(name, sizes));
    let pages = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    (h, pages)
}

#[test]
fn several_pages_are_selected_with_command_and_shift() {
    let after = |name: &str, clicks: &[(usize, Modifiers)]| {
        let (mut h, old) = open_blank(name, &[(595, 300); 6]);
        for (number, modifiers) in clicks {
            let at = thumb(&mut h, *number);
            click_with(&mut h, at, *modifiers);
        }
        keys(&mut h, Key::Delete, 1);
        let left = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
        old.iter().enumerate().filter(|(_, p)| !left.contains(p)).map(|(i, _)| i + 1).collect::<Vec<_>>()
    };
    let (none, shift, command) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND);
    assert_eq!(after("shift", &[(2, none), (4, shift)]), [2, 3, 4]);
    assert_eq!(after("shift_up", &[(5, none), (3, shift)]), [3, 4, 5]);
    assert_eq!(after("toggle", &[(1, none), (3, command), (1, command)]), [3]);
    assert_eq!(after("anchor", &[(1, none), (3, command), (5, shift)]), [3, 4, 5]);
}

#[test]
fn selected_pages_are_dragged_together() {
    let (mut h, old) = open_blank("drag_two", &[(595, 300); 5]);
    let (first, second, last) = (thumb(&mut h, 1), thumb(&mut h, 2), thumb(&mut h, 5));
    click(&mut h, first);
    click_with(&mut h, second, Modifiers::COMMAND);
    let end = last + vec2(0.0, 60.0);
    drag(&mut h, first, &[first + vec2(0.0, 30.0), end - vec2(0.0, 5.0), end]);
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), [old[2], old[3], old[4], old[0], old[1]]);
}

#[test]
fn page_list_scrolls_while_a_page_is_dragged_to_its_edge() {
    let (mut h, old) = open_blank("edge_scroll", &[(595, 300); 20]);
    let first = thumb(&mut h, 1);
    let (last_shown, _) = page_labels(&mut h).pop_last().unwrap();
    let bottom = Pos2::new(first.x, app(&mut h).page_area().bottom() - 50.0);
    h.event(Event::PointerMoved(first));
    h.step();
    button(&mut h, first, true, Modifiers::NONE);
    for y in [30.0, 60.0] {
        h.event(Event::PointerMoved(first + vec2(0.0, y)));
        h.step();
    }
    h.event(Event::PointerMoved(bottom));
    h.run_steps(90);
    button(&mut h, bottom, false, Modifiers::NONE);
    h.run_steps(2);
    let new = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    let at = new.iter().position(|p| *p == old[0]).unwrap() + 1;
    assert!(at > last_shown + 2, "dropped at {at}, {last_shown} were visible before");
}

#[test]
fn page_list_follows_the_page_in_view() {
    let (mut h, _) = open_blank("follow", &[(595, 300); 20]);
    assert!(!page_labels(&mut h).contains_key(&20));
    wheel(&mut h, -20_000.0);
    h.run_steps(60);
    assert!(page_labels(&mut h).contains_key(&20));
}

/// Pulls the right edge of the page list to these places, one after the other.
fn resize_list(h: &mut Ui, path: &[f32], mut check: impl FnMut(&mut Ui)) {
    let y = app(h).page_area().center().y;
    let mut x = app(h).page_area().left() - 2.0;
    h.event(Event::PointerMoved(Pos2::new(x, y)));
    h.step();
    button(h, Pos2::new(x, y), true, Modifiers::NONE);
    for to in path {
        while x != *to {
            x += (to - x).clamp(-9.0, 9.0);
            h.event(Event::PointerMoved(Pos2::new(x, y)));
            h.step();
            check(h);
        }
        h.step();
        assert!((app(h).page_area().left() - to).abs() < 2.0, "pulled to {to} from {x}, but at {}", app(h).page_area().left());
    }
    button(h, Pos2::new(x, y), false, Modifiers::NONE);
    h.run_steps(30);
    check(h);
}

#[test]
fn page_list_stays_at_the_page_while_it_is_resized() {
    let mixed = (0..120).map(|i| if i % 3 == 0 { (842, 595) } else { (595, 842) }).collect();
    // Of these, several fit into the view.
    let low = vec![(595, 300); 120];
    for (name, sizes) in [("resize_mixed", mixed), ("resize_low", low)] {
        resize_list_of(name, &sizes);
    }
}

fn resize_list_of(name: &str, sizes: &[(i32, i32)]) {
    let (mut h, _) = open_blank(name, sizes);
    // At the top, it stays there.
    let first = page_labels(&mut h)[&1];
    let start = app(&mut h).page_area().left();
    resize_list(&mut h, &[320.0, 140.0, start], |h| assert!(page_labels(h).contains_key(&1)));
    assert!((page_labels(&mut h)[&1] - first).length() < 1.5);

    for page in [17, 90, 120] {
        type_page(&mut h, &page.to_string(), Key::Enter);
        h.run_steps(60);
        let before = page_labels(&mut h)[&page];
        resize_list(&mut h, &[320.0, 140.0, 250.0, start], |h| {
            let shown = page_labels(h);
            assert!(shown.contains_key(&page), "page {page} is gone, there are {:?}", shown.keys());
            assert_eq!(app(h).current_index() + 1, page);
        });
        let after = page_labels(&mut h)[&page];
        // At the end of the list, the space below the last page counts.
        assert!((after - before).length() < 3.0, "page {page} was at {before:?} and is at {after:?}");
    }

    // Scrolled to somewhere else, the pages shown there stay.
    let over_list = Pos2::new(90.0, 400.0);
    for _ in 0..10 {
        h.event(Event::PointerMoved(over_list));
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 1000.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(30);
    }
    let shown: Vec<_> = page_labels(&mut h).into_keys().collect();
    assert!(shown[0] > 1 && !shown.contains(&120), "{shown:?}");
    let middle = shown[shown.len() / 2];
    resize_list(&mut h, &[320.0, 140.0, start], |h| {
        let now = page_labels(h);
        assert!(now.keys().any(|n| n.abs_diff(middle) <= 1), "{middle} is gone, there are {:?}", now.keys());
    });
}

#[test]
fn long_strips_do_not_fill_the_page_list() {
    let (mut h, _) = open_blank("strip", &[(100, 3000), (595, 842)]);
    let labels = page_labels(&mut h);
    let (first, second) = (labels[&1], labels[&2]);
    assert!(first.y < 386.0 && second.y > first.y, "{first:?} {second:?}");
}

#[test]
fn page_menu_takes_the_selection_from_the_page_and_keeps_the_last_page() {
    let mut h = start(Some("chrome.pdf"));
    select_picture(&mut h);
    let only = thumb(&mut h, 1);
    right_click(&mut h, only);
    assert!(app(&mut h).selected.is_none());
    h.get_by_label("Delete page").click();
    h.run_steps(4);
    assert!(page_count(&mut h) == 1 && app(&mut h).message_text().is_none(), "the entry does nothing");
}

#[test]
fn page_list_is_visible_again_for_every_opened_file() {
    let path = std::env::temp_dir().join(format!("rusticpdf-pages-{}/settings.txt", std::process::id()));
    let mut h = start_with(Some("forms_and_clips.pdf"), || Settings::load_from(path.clone()));
    let wide = app(&mut h).page_area().width();
    // The panel on the right stays the way the user has set it.
    let right = h.get_by_label("Hide this panel").rect().center();
    click(&mut h, right);
    settle(&mut h);
    // A page is selected in the list when it is folded away.
    click(&mut h, Pos2::new(90.0, 196.0));
    let at = Pos2::new(28.0, right.y);
    click(&mut h, at);
    h.run_steps(3);
    shot(&mut h, "15_pages_closed");
    assert!(h.query_by_label("Pages").is_none());
    assert!(app(&mut h).page_area().width() > wide + 300.0, "the page gets the space");
    assert!(off_center(&mut h, 0).x.abs() < 1.0);
    keys(&mut h, Key::Delete, 2);
    assert_eq!(page_count(&mut h), 2, "a page that cannot be seen was deleted");
    // Files can still be dropped: they come after the page in view. That is
    // not a newly opened file, so the list stays folded.
    drop_file(&mut h, Pos2::new(20.0, 400.0), &["chrome.pdf"]);
    assert_eq!(page_count(&mut h), 3);
    assert!(lines(&mut h, 1).contains(&"Quarterly report".into()));
    assert!(h.query_by_label("Pages").is_none());
    // The button is in the same place.
    click(&mut h, at);
    h.run_steps(3);
    assert!(h.query_by_label("Pages").is_some());
    click(&mut h, at);
    h.run_steps(3);
    assert!(h.query_by_label("Pages").is_none());

    app(&mut h).open_path(&fixture("chrome.pdf"));
    settle(&mut h);
    assert!(h.query_by_label("Pages").is_some(), "visible for the new file");
    assert!(h.query_by_label("Nothing selected").is_none(), "the right side is not affected");
    assert!(off_center(&mut h, 0).x.abs() < 1.0);

    // The same after a restart, even with a file from the version that remembered the list.
    std::fs::write(&path, "panel=closed\npages=closed\n").unwrap();
    let h = start_with(Some("chrome.pdf"), || Settings::load_from(path.clone()));
    assert!(h.query_by_label("Pages").is_some() && h.query_by_label("Nothing selected").is_none());
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn keys_work_again_when_a_number_field_disappears_while_typing() {
    let mut h = start(Some("chrome.pdf"));
    select_picture(&mut h);
    type_angle(&mut h, "30");
    app(&mut h).selected = None;
    h.run_steps(4);
    // The field is gone, the Delete key belongs to the page again.
    select_picture(&mut h);
    assert!(h.query_by_label("Enter").is_none());
    keys(&mut h, Key::Delete, 1);
    assert!(scene(&mut h, 0).pictures.is_empty());
}

/// Swipe with two fingers on a trackpad, and leave them there.
fn swipe(h: &mut Ui, delta: Vec2) {
    let at = app(h).page_area().center();
    h.event(Event::PointerMoved(at));
    for phase in [egui::TouchPhase::Start, egui::TouchPhase::Move, egui::TouchPhase::Move] {
        let delta = if phase == egui::TouchPhase::Start { Vec2::ZERO } else { delta / 2.0 };
        let source = egui::MouseWheelSource::Trackpad;
        h.event(Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, phase, modifiers: Modifiers::NONE, source });
        h.step();
    }
}

#[test]
fn only_pages_wider_than_the_view_move_sideways() {
    // The last page is wider than the view when the others fit.
    let mixed = blank("sideways", &[(595, 842), (595, 842), (842, 595)]);
    let mut h = start(None);
    app(&mut h).open_path(&mixed);
    settle(&mut h);
    // Fixed zoom: fitting would make the wide page narrower.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Plus);
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Minus);
    h.run_steps(3);
    for x in [-200.0, 200.0, 200.0] {
        swipe(&mut h, vec2(x, 0.0));
        assert!(off_center(&mut h, 0).x.abs() < 0.6, "{:?}", off_center(&mut h, 0));
    }
    let ids = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    while app(&mut h).page_rect(ids[2]).is_none_or(|r| r.top() > app(&mut h).page_area().center().y) {
        wheel(&mut h, -100.0);
        for (i, id) in ids.iter().enumerate() {
            if app(&mut h).page_rect(*id).is_some() {
                assert!(off_center(&mut h, i).x.abs() < 0.6, "page {i}: {:?}", off_center(&mut h, i));
            }
        }
    }
    // Both are visible: only the wide one moves, up to its edge.
    scroll(&mut h, vec2(-400.0, 0.0));
    let (area, wide) = (app(&mut h).page_area(), app(&mut h).page_rect(ids[2]).unwrap());
    assert!((area.right() - wide.right() - 28.0).abs() < 1.0, "{area:?} {wide:?}");
    assert!(off_center(&mut h, 1).x.abs() < 0.6);
    shot(&mut h, "11_mixed_pages_sideways");
    // It is gone, and the other one stays where it is.
    while app(&mut h).page_rect(ids[2]).is_some() {
        wheel(&mut h, 100.0);
        assert!(off_center(&mut h, 1).x.abs() < 0.6);
    }
    swipe(&mut h, vec2(200.0, 0.0));
    assert!(off_center(&mut h, 1).x.abs() < 0.6);
    std::fs::remove_file(mixed).unwrap();
}

#[test]
fn a_page_moved_sideways_stays_there_when_a_wider_one_comes_into_view() {
    let mixed = blank("wider", &[(595, 842), (842, 595)]);
    let mut h = start(None);
    app(&mut h).open_path(&mixed);
    settle(&mut h);
    for _ in 0..3 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Plus);
        h.run_steps(3);
    }
    scroll(&mut h, vec2(-2000.0, 0.0));
    let ids = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    assert!(app(&mut h).page_rect(ids[1]).is_none());
    let before = off_center(&mut h, 0).x;
    assert!(before < -50.0, "{before}");
    while app(&mut h).page_rect(ids[1]).is_none() {
        wheel(&mut h, -50.0);
        assert!((off_center(&mut h, 0).x - before).abs() < 1.0, "{before} {:?}", off_center(&mut h, 0));
    }
    assert!((off_center(&mut h, 1).x - before).abs() < 1.0, "{before} {:?}", off_center(&mut h, 1));
    std::fs::remove_file(mixed).unwrap();
}

#[test]
fn fit_brings_the_page_back_to_the_middle() {
    let mixed = blank("fit", &[(595, 842), (595, 842), (1191, 842)]);
    for (sideways, shortcut) in [(-250.0, false), (250.0, true)] {
        let mut h = start(None);
        app(&mut h).open_path(&mixed);
        settle(&mut h);
        let page = app(&mut h).open.as_ref().unwrap().pdf.pages()[0];
        let width = app(&mut h).page_rect(page).unwrap().width();
        wheel(&mut h, -150.0);
        // Only a page that does not fit can be moved sideways.
        for _ in 0..3 {
            h.key_press_modifiers(Modifiers::COMMAND, Key::Plus);
            h.run_steps(3);
        }
        scroll(&mut h, vec2(sideways, 0.0));
        let before = off_center(&mut h, 0);
        assert!(before.x.abs() > 100.0, "{before:?}");
        if shortcut {
            h.key_press_modifiers(Modifiers::COMMAND, Key::Num0);
        } else {
            h.get_by_label("Fit").click();
        }
        h.run_steps(30);
        let after = off_center(&mut h, 0);
        assert!(after.x.abs() < 1.0, "{after:?}");
        assert!((app(&mut h).page_rect(page).unwrap().width() - width).abs() < 1.0);
    }
    std::fs::remove_file(mixed).unwrap();
}

#[test]
fn fit_button_shows_whether_the_page_is_being_fitted() {
    use egui::accesskit::Toggled;
    use egui_kittest::kittest::NodeT;
    let is_on = |h: &Ui| h.get_by_label("Fit").accesskit_node().toggled() == Some(Toggled::True);
    assert!(!is_on(&start(None)), "nothing to fit without a file");
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let mut h = start(Some("chrome.pdf"));
        h.ctx.set_theme(theme);
        h.run_steps(3);
        assert!(is_on(&h));
        shot(&mut h, &format!("fit_on_{theme:?}"));
        h.key_press_modifiers(Modifiers::COMMAND, Key::Plus);
        h.run_steps(3);
        assert!(!is_on(&h), "zooming ends it");
        shot(&mut h, &format!("fit_off_{theme:?}"));
        h.get_by_label("Fit").click();
        h.run_steps(3);
        assert!(is_on(&h));
        // The shortcut does not turn it off.
        h.key_press_modifiers(Modifiers::COMMAND, Key::Num0);
        h.run_steps(3);
        assert!(is_on(&h));
    }
}

#[test]
fn a_click_on_fit_turns_it_off_and_leaves_the_page_as_it_is() {
    use egui::accesskit::Toggled;
    use egui_kittest::kittest::NodeT;
    let is_on = |h: &Ui| h.get_by_label("Fit").accesskit_node().toggled() == Some(Toggled::True);
    let mut h = start(Some("chrome.pdf"));
    let page = app(&mut h).open.as_ref().unwrap().pdf.pages()[0];
    wheel(&mut h, -150.0);
    let before = app(&mut h).page_rect(page).unwrap();
    h.get_by_label("Fit").click();
    h.run_steps(3);
    assert!(!is_on(&h));
    assert_eq!(app(&mut h).page_rect(page), Some(before));
    // The page no longer follows the width of the window.
    h.set_size(vec2(900.0, 736.0));
    h.run_steps(3);
    let width = app(&mut h).page_rect(page).unwrap().width();
    assert!((width - before.width()).abs() < 0.1, "{width} {before:?}");
    h.get_by_label("Fit").click();
    h.run_steps(3);
    assert!(is_on(&h));
    let width = app(&mut h).page_rect(page).unwrap().width();
    assert!((width - before.width()).abs() > 10.0, "{width} {before:?}");
}

#[test]
fn history_lists_all_changes_and_jumps_to_any_of_them() {
    let mut h = start(Some("chrome.pdf"));
    let title = |h: &mut Ui| lines(h, 0)[0].clone();
    // Four changes: text, rotation, inserted pages, deleted page.
    app(&mut h).granularity = Granularity::Word;
    let p = word(&mut h, "report");
    double_click(&mut h, p);
    h.event(Event::Text("summary".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    select_picture(&mut h);
    type_angle(&mut h, "30");
    h.key_press(Key::Enter);
    h.run_steps(4);
    let path = std::env::temp_dir().join(format!("rusticpdf-history-{}.pdf", std::process::id()));
    assert!(app(&mut h).save_to(&path));
    app(&mut h).insert_files(&[fixture("forms_and_clips.pdf")], 1);
    settle(&mut h);
    // The inserted pages are selected; only one of them is deleted.
    let second = Pos2::new(90.0, 416.0);
    click(&mut h, second);
    settle(&mut h);
    right_click(&mut h, second);
    h.get_by_label("Delete page").click();
    h.run_steps(4);
    assert_eq!(page_count(&mut h), 2);
    let end = app(&mut h).open.as_ref().unwrap().pdf.to_bytes().unwrap();

    h.get_by_label("History").click();
    h.run_steps(4);
    shot(&mut h, "16_history");
    let entries = [
        "Opened ".to_string() + path.file_name().unwrap().to_str().unwrap(),
        "Edit text report → summary".into(),
        "Rotate +30° · Picture".into(),
        "Insert pages 2 pages from “forms_and_clips.pdf”".into(),
        "Delete pages Page 2".into(),
    ];
    let place = |h: &Ui, i: usize| h.get_by_label(&entries[i]).rect().center();
    // Latest first.
    assert!((1..5).all(|i| place(&h, i).y < place(&h, i - 1).y));

    // The list stays open while going back and forth, in any order.
    for (i, pages, angle_now, text) in [
        (2, 1, 30.0, "Quarterly summary"),
        (0, 1, 0.0, "Quarterly report"),
        (4, 2, 30.0, "Quarterly summary"),
        (1, 1, 0.0, "Quarterly summary"),
        (3, 3, 30.0, "Quarterly summary"),
    ] {
        let at = place(&h, i);
        click(&mut h, at);
        h.run_steps(4);
        assert_eq!((page_count(&mut h), title(&mut h)), (pages, text.to_string()), "{}", entries[i]);
        assert!((angle(&mut h) - angle_now).abs() < 1e-3, "{}", entries[i]);
        assert_eq!(dirty(&mut h), i != 2, "saved after the rotation");
    }
    shot(&mut h, "17_history_middle");
    let at = place(&h, 4);
    click(&mut h, at);
    h.run_steps(3);
    assert!(app(&mut h).open.as_ref().unwrap().pdf.to_bytes().unwrap() == end, "the same document as before");

    // Going back and changing something else drops what came after.
    let at = place(&h, 1);
    click(&mut h, at);
    let empty = app(&mut h).page_area().center_bottom() - vec2(0.0, 30.0);
    click(&mut h, empty);
    h.run_steps(3);
    assert!(h.query_by_label(&entries[1]).is_none(), "a click elsewhere closes the list");
    select_picture(&mut h);
    keys(&mut h, Key::Delete, 1);
    // Unfinished typing is part of the list as soon as it is opened.
    let p = word(&mut h, "Serif");
    double_click(&mut h, p);
    h.event(Event::Text("Sans".into()));
    h.run_steps(2);
    h.get_by_label("History").click();
    h.run_steps(4);
    assert!(h.query_by_label(&entries[2]).is_none());
    assert!(h.query_by_label("Delete picture Picture").is_some());
    assert!(h.query_by_label("Edit text Serif → Sans").is_some());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn the_website_link_opens_the_browser() {
    for (file, width) in [(None, 1240.0), (Some("chrome.pdf"), 1240.0), (Some("chrome.pdf"), 870.0)] {
        let mut h = start(file);
        h.set_size(vec2(width, 896.0));
        shot(&mut h, &format!("website-{}-{width}", file.is_some()));
        h.ctx.set_theme(egui::Theme::Light);
        shot(&mut h, &format!("website-{}-{width}-light", file.is_some()));
        let rect = h.get_by_label("detailed-charts.com").rect();
        assert!(rect.right() <= width && rect.right() > width - 20.0, "{rect:?}");
        let fit = h.get_by_label("Fit").rect();
        assert!((rect.center().y - fit.center().y).abs() < 0.6 && fit.right() < rect.left(), "{rect:?} {fit:?}");
        h.get_by_label("detailed-charts.com").click();
        h.step();
        let opened = h.output().platform_output.commands.iter().any(
            |c| matches!(c, egui::OutputCommand::OpenUrl(o) if o.url == "https://www.detailed-charts.com/"),
        );
        assert!(opened);
    }
}

#[test]
fn long_history_opens_at_the_current_change() {
    let mut h = start(Some("chrome.pdf"));
    for _ in 0..30 {
        select_picture(&mut h);
        app(&mut h).rotate_by(3.0);
        h.run_steps(3);
    }
    app(&mut h).go_to_change(4);
    h.run_steps(3);
    assert!((angle(&mut h) - 12.0).abs() < 1e-3);
    h.get_by_label("History").click();
    h.run_steps(4);
    shot(&mut h, "18_long_history");
    let mut rows: Vec<_> = h.get_all_by_label("Rotate +3° · Picture").map(|r| r.rect().center()).collect();
    rows.sort_by(|a, b| b.y.total_cmp(&a.y));
    // The fourth change is visible, a click on the one below it goes one step back.
    assert!(rows[3].y > 60.0 && rows[3].y < 480.0, "{:?}", rows[3]);
    click(&mut h, rows[2]);
    h.run_steps(4);
    assert!((angle(&mut h) - 9.0).abs() < 1e-3, "{}", angle(&mut h));
}

#[test]
fn history_shows_when_something_was_changed() {
    let now = || chrono::Local::now().naive_local();
    let read = |h: &Ui, label: &str| {
        let text = h.get_by_label(label).value().unwrap();
        chrono::NaiveDateTime::parse_from_str(&text, "%d.%m.%Y  %H:%M:%S").unwrap_or_else(|e| panic!("{text}: {e}"))
    };
    let second = chrono::Duration::seconds(1);
    let start_time = now() - second;
    let mut h = start(Some("chrome.pdf"));
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let before = now() - second;
    select_picture(&mut h);
    app(&mut h).rotate_by(5.0);
    h.run_steps(4);
    let after = now();
    h.get_by_label("History").click();
    h.run_steps(4);
    shot(&mut h, "20_history_times");
    let (opened, turned) = (read(&h, "Opened chrome.pdf"), read(&h, "Rotate +5° · Picture"));
    assert!(opened >= start_time && turned > before && turned <= after && turned - opened >= second, "{opened} {turned}");
    // Going back and forth is not a change: the time stays.
    app(&mut h).undo();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    app(&mut h).redo();
    h.run_steps(4);
    assert_eq!(read(&h, "Rotate +5° · Picture"), turned);
    // Opening the file again starts from the beginning.
    h.key_press_modifiers(Modifiers::COMMAND, Key::W);
    h.run_steps(3);
    h.get_by_label("Don't save").click();
    h.run_steps(3);
    app(&mut h).open_path(&fixture("chrome.pdf"));
    settle(&mut h);
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.history().count(), 0);
    assert!(h.query_by_label("Rotate +5° · Picture").is_none());
}

/// A page with text in Helvetica: (x, y, size, text).
fn text_page(name: &str, rotate: i32, texts: &[(f64, f64, f64, &str)]) -> PathBuf {
    let mut content = String::new();
    for (x, y, size, text) in texts {
        // A font for bullets, whose descent has the wrong sign.
        let font = if *text == "*" { "F2" } else { "F1" };
        content += &format!("BT /{font} {size} Tf {x} {y} Td ({text}) Tj ET\n");
    }
    content_page(name, rotate, &content)
}

fn content_page(name: &str, rotate: i32, content: &str) -> PathBuf {
    let objects = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".into(),
        format!("<</Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Rotate {rotate} /Contents 4 0 R /Resources <</Font <</F1 5 0 R /F2 6 0 R>>>>>>"),
        format!("<</Length {}>>\nstream\n{content}\nendstream", content.len() + 1),
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>".into(),
        "<</Type /Font /Subtype /Type1 /BaseFont /Bullets /Encoding /WinAnsiEncoding /FirstChar 42 /LastChar 42 /Widths [400] /FontDescriptor 7 0 R>>".into(),
        "<</Type /FontDescriptor /FontName /Bullets /Flags 32 /Ascent 899 /Descent 205>>".into(),
    ];
    let mut out = "%PDF-1.7\n".to_string();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, o) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
    }
    let at = out.len();
    out += &format!("{table}trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{at}\n%%EOF\n", objects.len() + 1);
    let path = std::env::temp_dir().join(format!("rusticpdf-{name}-{}.pdf", std::process::id()));
    std::fs::write(&path, out).unwrap();
    path
}

fn open_texts<'a>(name: &str, rotate: i32, texts: &[(f64, f64, f64, &str)]) -> Ui<'a> {
    open_page(text_page(name, rotate, texts))
}

/// Opens a file that is only made for the test.
fn open_page<'a>(path: PathBuf) -> Ui<'a> {
    let mut h = start(None);
    app(&mut h).open_path(&path);
    std::fs::remove_file(path).unwrap();
    settle(&mut h);
    h
}

/// Click behind the last letter of the line with this text and type.
fn type_at_end(h: &mut Ui, at: &str, text: &str) {
    let p = word(h, at);
    double_click(h, p);
    h.key_press(Key::End);
    h.run_steps(2);
    type_slowly(h, text);
}

fn type_slowly(h: &mut Ui, text: &str) {
    for c in text.chars() {
        h.event(Event::Text(c.into()));
        h.run_steps(2);
    }
}

/// (left, right, baseline) of the line with this text.
fn extent(h: &mut Ui, text: &str) -> (f64, f64, f64) {
    let s = scene(h, 0);
    let l = s.lines.iter().enumerate().find(|(i, l)| s.text(*i, 0..l.units.len()).trim() == text);
    let (_, l) = l.unwrap_or_else(|| panic!("{text:?} not in {:#?}", lines(h, 0)));
    let letters = l.units.iter().rposition(|u| !u.is_space()).unwrap() + 1;
    let (x0, x1) = l.extent(&(0..letters));
    let (a, b) = (l.frame.apply((x0, 0.0)), l.frame.apply((x1, 0.0)));
    (a.0, b.0, a.1)
}

/// Lines without the space that stays behind where a line was broken.
fn trimmed(h: &mut Ui) -> Vec<String> {
    lines(h, 0).iter().map(|l| l.trim_end().to_string()).collect()
}

const PARAGRAPH: [(f64, f64, f64, &str); 4] = [
    (72.0, 700.0, 12.0, "This paragraph has a few lines of text that were wrapped"),
    (72.0, 685.0, 12.0, "at the edge of a column by the program that wrote the"),
    (72.0, 670.0, 12.0, "file, and it ends here."),
    (72.0, 600.0, 12.0, "Another paragraph."),
];

/// The fields for the size used to raise it to the smallest one that can be chosen.
#[test]
fn selecting_something_tiny_does_not_change_it() {
    let mut h = open_texts("tiny_text", 0, &[(72.0, 700.0, 0.3, "Tiny"), (72.0, 600.0, 12.0, "Normal")]);
    let p = word(&mut h, "Tiny");
    click(&mut h, p);
    h.run_steps(5);
    assert!(app(&mut h).selected.is_some() && !dirty(&mut h));
    let mut h = open_page(content_page("tiny_box", 0, "1 0 0 RG 0 1 0 rg 1 w 200 600 0.6 0.6 re B"));
    let page = scene(&mut h, 0).page;
    let p = app(&mut h).screen_pos(page, (200.3, 600.3)).unwrap();
    click(&mut h, p);
    h.run_steps(5);
    assert!(app(&mut h).selected.is_some() && !dirty(&mut h));
}

#[test]
fn a_full_line_continues_on_the_next_one() {
    let mut h = open_texts("wrap", 0, &PARAGRAPH);
    let right = extent(&mut h, PARAGRAPH[0].3).1;
    let p = word(&mut h, "few") - vec2(3.0, 0.0);
    click_twice(&mut h, p);
    type_slowly(&mut h, "surprisingly ");
    shot(&mut h, "21_wrapped");
    let now = trimmed(&mut h);
    assert_eq!(
        now,
        [
            "This paragraph has a surprisingly few lines of text that",
            "were wrapped at the edge of a column by the program",
            "that wrote the file, and it ends here.",
            "Another paragraph.",
        ]
    );
    for (i, y) in [700.0, 685.0, 670.0].into_iter().enumerate() {
        let (x0, x1, y1) = extent(&mut h, &now[i]);
        assert!((x0 - 72.0).abs() < 0.01 && x1 < right + 1.0 && (y1 - y).abs() < 0.01, "{x0} {x1} {y1}");
    }
    // Taking the word out again brings everything back.
    keys(&mut h, Key::Backspace, 13);
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3));
    type_slowly(&mut h, "very surprisingly ");
    keys(&mut h, Key::Enter, 1);
    let end = trimmed(&mut h);
    app(&mut h).undo();
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3), "one undo step");
    app(&mut h).redo();
    assert_eq!(trimmed(&mut h), end);
}

#[test]
fn typing_goes_on_below_the_last_line() {
    let mut h = open_texts("below", 0, &PARAGRAPH);
    type_at_end(&mut h, "ends", " It goes on and on, because there is a lot to say about it");
    shot(&mut h, "22_new_line");
    let now = trimmed(&mut h);
    assert_eq!(now[2], "file, and it ends here. It goes on and on, because there");
    assert_eq!(now[3], "is a lot to say about it");
    let (x0, _, y) = extent(&mut h, "is a lot to say about it");
    assert!((x0 - 72.0).abs() < 0.01 && (y - 655.0).abs() < 0.01, "{x0} {y}");
    // The mouse puts the cursor into the new line as well.
    let p = word(&mut h, "lot");
    click(&mut h, p - vec2(3.0, 0.0));
    type_slowly(&mut h, "whole ");
    assert!(trimmed(&mut h).contains(&"is a whole lot to say about it".into()), "{:#?}", trimmed(&mut h));
    keys(&mut h, Key::Enter, 1);
    // The new line now belongs to the paragraph like any other.
    let p = word(&mut h, "goes") - vec2(3.0, 0.0);
    double_click(&mut h, p);
    double_click(&mut h, p);
    keys(&mut h, Key::Escape, 1);
    type_at_end(&mut h, "goes", " truly");
    let now = trimmed(&mut h);
    assert!(now.contains(&"truly is a whole lot to say about it".into()), "{now:#?}");
}

#[test]
fn single_lines_use_the_width_of_the_page() {
    // A heading, a short list and table cells are no wrapped paragraphs.
    let texts = [
        (72.0, 780.0, 20.0, "Heading"),
        (72.0, 700.0, 12.0, "Apples"),
        (72.0, 685.0, 12.0, "Oranges"),
        (72.0, 670.0, 12.0, "Kiwis"),
        (72.0, 500.0, 12.0, "Name"),
        (160.0, 500.0, 12.0, "Price"),
    ];
    let mut h = open_texts("single", 0, &texts);
    type_at_end(&mut h, "Apples", " from the garden of my neighbor");
    keys(&mut h, Key::Enter, 1);
    assert_eq!(trimmed(&mut h)[1..3], ["Apples from the garden of my neighbor", "Oranges"]);
    type_at_end(&mut h, "Heading", " of a page with quite a lot of words in it, and more");
    keys(&mut h, Key::Enter, 1);
    let now = trimmed(&mut h);
    assert_eq!(now[..2], ["Heading of a page with quite a lot of words in it,", "and more"], "{now:#?}");
    type_at_end(&mut h, "Name", " of the product");
    keys(&mut h, Key::Enter, 1);
    shot(&mut h, "23_single_lines");
    let now = trimmed(&mut h);
    assert!(now.contains(&"Price".into()) && now.contains(&"Name of the".into()), "not into the next cell: {now:#?}");
}

#[test]
fn the_rest_of_a_table_row_stays_while_a_word_is_typed() {
    let rows = "BT /F1 12 Tf 15 TL 72 700 Td [(Low for the year)-9000(27.30)-3000(38.36)] TJ T* \
        [(Number of shares)-9000(416.48)-3000(416.49)] TJ ET";
    for granularity in [Granularity::Word, Granularity::Letter] {
        let mut h = open_page(content_page("row", 0, rows));
        app(&mut h).granularity = granularity;
        let places = |h: &mut Ui| ["Low", "27.30", "38.36", "Number", "416.49"].map(|text| word(h, text));
        let before = places(&mut h);
        let p = word(&mut h, "year");
        double_click(&mut h, p);
        type_slowly(&mut h, "whole year ");
        shot(&mut h, &format!("23_table_row_{granularity:?}"));
        assert!(lines(&mut h, 0).iter().any(|l| l.contains("Low for the whole year")), "{:#?}", lines(&mut h, 0));
        let now = places(&mut h);
        assert!(before.iter().zip(now).all(|(a, b)| (*a - b).length() < 0.1), "{granularity:?} {before:?} {now:?}");
    }
}

#[test]
fn justified_text_stays_justified() {
    let mut h = start(Some("chrome.pdf"));
    let first = trimmed(&mut h)[1].clone();
    let (left, right, _) = extent(&mut h, &first);
    let p = word(&mut h, "brown") - vec2(3.0, 0.0);
    click_twice(&mut h, p);
    type_slowly(&mut h, "clever and surprisingly quick ");
    shot(&mut h, "24_justified");
    let now = trimmed(&mut h);
    assert_eq!(now[1], "The quick clever and surprisingly quick brown fox jumps over the lazy dog, and");
    assert!(now[2].starts_with("justified text makes the spacing between words"), "{now:#?}");
    let (x0, x1, _) = extent(&mut h, &now[1]);
    assert!((x0 - left).abs() < 0.01 && (x1 - right).abs() < 0.5, "{x0} {x1}, before {left} {right}");
}

#[test]
fn text_can_be_added_anywhere() {
    for rotate in [0, 90, 180, 270] {
        let mut h = open_texts("add", rotate, &[(200.0, 400.0, 14.0, "Something")]);
        let add = |h: &mut Ui| {
            h.get_by_label("Add").click();
            h.run_steps(3);
            h.get_by_label("Text").click();
            h.run_steps(3);
        };
        let page = app(&mut h).open.as_ref().unwrap().pdf.pages()[0];
        let at = app(&mut h).page_rect(page).unwrap().min + vec2(60.0, 120.0);
        // Esc, and a text nobody types, leave nothing behind.
        add(&mut h);
        keys(&mut h, Key::Escape, 1);
        click(&mut h, at);
        assert_eq!(lines(&mut h, 0), ["Something"]);
        add(&mut h);
        click(&mut h, at);
        h.run_steps(3);
        assert_eq!(lines(&mut h, 0), ["Something", "Text"]);
        if rotate == 0 {
            shot(&mut h, "25_new_text");
        }
        keys(&mut h, Key::Enter, 1);
        assert_eq!(lines(&mut h, 0), ["Something"]);
        assert!(!dirty(&mut h) && app(&mut h).selected.is_none());

        add(&mut h);
        click(&mut h, at);
        type_slowly(&mut h, "Größe 5 €");
        keys(&mut h, Key::Enter, 1);
        assert_eq!(lines(&mut h, 0), ["Something", "Größe 5 €"]);
        let s = scene(&mut h, 0);
        let sel = Selection::Text { line: 1, units: 0..9 };
        assert!(s.angle(&sel).abs() < 1e-6, "upright on a page turned by {rotate}");
        assert!((s.lines[1].size - 14.0).abs() < 0.01);
        let start = s.lines[1].frame.apply((0.0, 0.0));
        let start = app(&mut h).screen_pos(page, start).unwrap();
        assert!((start.x - at.x).abs() < 1.0 && (start.y - at.y).abs() < 14.0, "{start:?} {at:?}");
        // The font it needs is part of the saved file.
        let saved = Pdf::open(&app(&mut h).open.as_ref().unwrap().pdf.to_bytes().unwrap(), &ENGINE).unwrap();
        let s = Scene::build(&saved, saved.pages()[0], &ENGINE.std_widths);
        assert_eq!(s.text(1, 0..9), "Größe 5 €");
        app(&mut h).undo();
        assert_eq!(lines(&mut h, 0), ["Something"]);
        assert!(!dirty(&mut h));
    }
}

#[test]
fn long_new_text_is_wrapped() {
    let mut h = start(Some("forms_and_clips.pdf"));
    h.get_by_label("Add").click();
    h.run_steps(3);
    h.get_by_label("Text").click();
    h.run_steps(3);
    let at = app(&mut h).page_area().center();
    click(&mut h, at);
    let text = "Some longer text that does not fit into a single line, no matter how you look at it.";
    let before = lines(&mut h, 0).len();
    type_slowly(&mut h, text);
    shot(&mut h, "26_long_new_text");
    let now = lines(&mut h, 0);
    assert!(now.len() > before, "{now:#?}");
    assert_eq!(now[before - 1..].iter().map(|l| l.trim()).collect::<Vec<_>>().join(" "), text);
    let s = scene(&mut h, 0);
    assert!(s.lines.iter().all(|l| l.frame.apply((l.extent(&(0..l.units.len())).1, 0.0)).0 < s.page_box.x1));
}

/// Screen position of a point on a page as displayed: from the top left, y down.
fn on_page(h: &mut Ui, page: usize, x: f64, y: f64) -> Pos2 {
    let id = app(h).open.as_ref().unwrap().pdf.pages()[page];
    let (top, right) = (app(h).page_rect(id).expect("the page is visible"), scene(h, page).page_box.size().0);
    top.min + vec2(x as f32, y as f32) * (top.width() / right as f32)
}

/// Two pages, with a heading of the user as the last text of the first one, and
/// scrolled to the top of the second.
fn open_second_page<'a>(name: &str, rotate: i32, second: String) -> Ui<'a> {
    let first = text(72.0, 700.0, "One") + &text(72.0, 640.0, "Two") + "1 0 0 rg BT /F1 20 Tf 150 742 Td (Title) Tj ET\n";
    let mut h = open_pages(name, rotate, &[first, second], None);
    scroll_to_second_page(&mut h);
    h
}

fn scroll_to_second_page(h: &mut Ui) {
    for _ in 0..30 {
        let area = app(h).page_area();
        let id = app(h).open.as_ref().unwrap().pdf.pages()[1];
        if app(h).page_rect(id).is_some_and(|r| r.top() < area.top() + 60.0) {
            break;
        }
        wheel(h, -100.0);
        h.run_steps(20);
    }
    settle(h);
}

/// Start of the baseline of a line, as displayed.
fn start_of_line(h: &mut Ui, page: usize, line: usize) -> (f64, f64) {
    let s = scene(h, page);
    s.lines[line].frame.then(&s.page_box.to_view()).apply((s.lines[line].units[0].x0, 0.0))
}

fn add_text_at(h: &mut Ui, at: Pos2, modifiers: Modifiers) {
    click_button(h, "Add");
    click_button(h, "Text");
    h.event_modifiers(Event::PointerMoved(at), modifiers);
    h.step();
    shot(h, &format!("27_new_text_at_{:.0}_{:.0}", at.x, at.y));
    click_with(h, at, modifiers);
    type_slowly(h, "New");
    keys(h, Key::Enter, 1);
}

#[test]
fn new_text_lines_up_with_the_page_before() {
    // The title starts at (150, 100) as displayed. The middle of its letters is 7 higher.
    let mut h = open_second_page("line_up", 0, String::new());
    let at = on_page(&mut h, 1, 153.0, 95.0);
    add_text_at(&mut h, at, Modifiers::NONE);
    assert_eq!(lines(&mut h, 1), ["New"]);
    let (x, y) = start_of_line(&mut h, 1, 0);
    assert!(near(x, 150.0) && near(y, 100.0), "{x} {y}");
    let s = scene(&mut h, 1);
    assert!(near(s.lines[0].size, 20.0) && s.runs[0].color == Some([1.0, 0.0, 0.0]), "looks like the title");
    app(&mut h).undo();
    // Elsewhere only the left edge counts, and the text looks like the end of the page before.
    let at = on_page(&mut h, 1, 75.0, 250.0);
    add_text_at(&mut h, at, Modifiers::NONE);
    let (x, y) = start_of_line(&mut h, 1, 0);
    assert!(near(x, 72.0) && (y - 254.2).abs() < 1.0, "{x} {y}");
    assert!(near(scene(&mut h, 1).lines[0].size, 12.0));
    app(&mut h).undo();
    // Not with Alt, and not where nothing is near.
    for (x, modifiers) in [(75.0, Modifiers::ALT), (300.0, Modifiers::NONE)] {
        let at = on_page(&mut h, 1, x, 250.0);
        add_text_at(&mut h, at, modifiers);
        let start = start_of_line(&mut h, 1, 0).0;
        assert!((start - x).abs() < 0.6, "{start}, not {x}");
        app(&mut h).undo();
    }
}

#[test]
fn new_text_lines_up_with_most_of_the_text_on_the_page() {
    // A table with many columns, and then a page with other margins and a footer.
    let cell = |i: i32| text(143.0 + 60.0 * f64::from(i % 4), 700.0 - 20.0 * f64::from(i / 4), "Cell");
    let table: String = (0..20).map(cell).collect();
    let line = |i: i32| text(121.0, 700.0 - 14.0 * f64::from(i), "A long line of the text that most of this page consists of");
    let body: String = (0..6).map(line).collect();
    let footer = text(35.0, 40.0, "Annual") + &text(35.0, 26.0, "Report");
    let mut h = open_pages("line_up_most", 0, &[table, body + &footer], None);
    scroll_to_second_page(&mut h);
    for (x, goal) in [(124.0, 121.0), (146.0, 146.0), (206.0, 206.0), (38.0, 38.0)] {
        let at = on_page(&mut h, 1, x, 330.0);
        add_text_at(&mut h, at, Modifiers::NONE);
        let line = lines(&mut h, 1).iter().position(|l| l.trim() == "New").unwrap();
        let start = start_of_line(&mut h, 1, line).0;
        assert!((start - goal).abs() < 0.6, "{x}: {start}, not {goal}");
        app(&mut h).undo();
    }
}

#[test]
fn text_on_an_empty_page_looks_like_the_end_of_the_page_before() {
    // Most text is black and 12 high. The last line has a bullet of another
    // size, and below it there is only the number of the page.
    let first = text(72.0, 700.0, "Most of the text on this page looks like this line")
        + &text(72.0, 680.0, "and there is more of it in this line, which is long as well")
        + "0 0 1 rg BT /F1 7 Tf 72 300 Td (*) Tj /F1 9 Tf 12 0 Td (Smaller text in blue at the end) Tj ET\n"
        + "0 g BT /F1 14 Tf 500 40 Td (12) Tj ET\n";
    for (empty, size, color) in [(true, 9.0, [0.0, 0.0, 1.0]), (false, 16.0, [0.0; 3])] {
        let second = if empty { String::new() } else { "BT /F1 16 Tf 72 700 Td (Its own look) Tj ET\n".into() };
        let mut h = open_pages("look", 0, &[first.clone(), second], None);
        for _ in 0..30 {
            wheel(&mut h, -100.0);
        }
        settle(&mut h);
        let at = on_page(&mut h, 1, 200.0, 500.0);
        add_text_at(&mut h, at, Modifiers::NONE);
        let s = scene(&mut h, 1);
        let line = (0..s.lines.len()).find(|l| s.text(*l, 0..s.lines[*l].units.len()).trim() == "New").unwrap();
        assert!(near(s.lines[line].size, size), "{} not {size}", s.lines[line].size);
        assert_eq!(s.runs[s.lines[line].runs[0]].color.unwrap_or_default(), color);
    }
}

#[test]
fn moved_text_lines_up_with_the_page_before() {
    let mut h = open_second_page("move_line_up", 0, text(200.0, 642.0, "Moved"));
    // The title starts at (150, 100), this text at (200, 200).
    let from = on_page(&mut h, 1, 210.0, 196.0);
    let to = on_page(&mut h, 1, 163.0, 98.0);
    drag(&mut h, from, &[from + (to - from) / 2.0, to]);
    let (x, y) = start_of_line(&mut h, 1, 0);
    assert!(near(x, 150.0) && near(y, 100.0), "{x} {y}");
    app(&mut h).undo();
    assert!(!dirty(&mut h), "one undo step");
    // On the way it does not stick.
    drag(&mut h, from, &[to, from + vec2(60.0, 0.0)]);
    let (x, y) = start_of_line(&mut h, 1, 0);
    assert!(x > 220.0 && near(y, 200.0), "{x} {y}");
}

#[test]
fn text_lines_up_on_turned_pages() {
    // Upright on a page turned by 90°: starts at (100, 80) as displayed.
    let turned = |x: i32, y: i32, text: &str| format!("BT /F1 14 Tf 0 1 -1 0 {y} {x} Tm ({text}) Tj ET\n");
    let mut h = open_pages("line_up_turned", 90, &[turned(100, 80, "Above"), turned(300, 200, "Moved")], None);
    let from = on_page(&mut h, 1, 310.0, 196.0);
    let to = on_page(&mut h, 1, 112.0, 74.0);
    drag(&mut h, from, &[from + (to - from) / 2.0, to]);
    let (x, y) = start_of_line(&mut h, 1, 0);
    assert!(near(x, 100.0) && near(y, 80.0), "{x} {y}");
}

#[test]
fn moved_text_lines_up_on_the_right() {
    let mut h = open_second_page("move_right", 0, text(200.0, 642.0, "Moved further"));
    let right_of = |h: &mut Ui, page: usize, line: usize| {
        let (s, start) = (scene(h, page), start_of_line(h, page, line).0);
        let units = &s.lines[line].units;
        start + units[units.len() - 1].x1 - units[0].x0
    };
    // The lines before are too short to show where text ends, so that is as far
    // from the edge of the page as "One" is on the left: 595 - 72 = 523.
    let (goal, own) = (523.0, right_of(&mut h, 1, 0));
    // Alt is for exact moves, a tenth as far as the mouse.
    for (modifiers, wanted) in [(Modifiers::NONE, goal), (Modifiers::ALT, own + 0.1 * (goal + 3.0 - own))] {
        let from = on_page(&mut h, 1, 210.0, 196.0);
        let to = on_page(&mut h, 1, 210.0 + goal - own + 3.0, 296.0);
        drag_with(&mut h, from, &[from + (to - from) / 2.0, to], modifiers);
        let now = right_of(&mut h, 1, 0);
        assert!((now - wanted).abs() < 0.1, "{now}, not {wanted}");
        app(&mut h).undo();
    }
}

#[test]
fn the_sides_of_a_box_line_up_with_other_text() {
    let texts = [
        (72.0, 700.0, 12.0, "A line that shows how wide the text on this page is"),
        (100.0, 500.0, 12.0, "Some more words that are in a box of their own and long"),
    ];
    let mut h = open_paragraph("box_lines_up", 0, &texts);
    let goal = extent(&mut h, texts[0].3).1;
    let p = word(&mut h, "more");
    click(&mut h, p);
    let sides = |h: &mut Ui| {
        let s = scene(h, 0);
        let line = (0..s.lines.len()).find(|l| s.box_width(*l).is_some()).expect("a box");
        let left = start_of_line(h, 0, line).0;
        (left, left + s.box_width(line).unwrap())
    };
    // Released 4 beside the goal.
    let [_, low, high, _] = frame_corners(&mut h);
    let (from, zoom) = (low + (high - low) / 2.0, (on_page(&mut h, 0, 1.0, 0.0) - on_page(&mut h, 0, 0.0, 0.0)).x);
    let to = on_page(&mut h, 0, goal + 4.0, 338.0).x + 10.0_f32.max(0.3 * 12.0 * zoom);
    drag(&mut h, from, &[from + vec2(-20.0, 0.0), Pos2::new(to, from.y)]);
    settle(&mut h);
    let (left, right) = sides(&mut h);
    assert!(near(left, 100.0) && (right - goal).abs() < 0.1, "{left} {right}, not {goal}");
    pull(&mut h, 100.0 - 8.0, 338.0, -25.0);
    let (left, right) = sides(&mut h);
    assert!((left - 72.0).abs() < 0.1 && (right - goal).abs() < 0.1, "{left} {right}");
}

#[test]
fn boxes_line_up_with_the_letters_behind_spaces() {
    let indented = "A line with spaces in front of it, which nobody can see";
    let spaces = format!("      {indented}");
    let texts = [(72.0, 700.0, 12.0, &spaces[..]), (100.0, 500.0, 12.0, "Some more words that are in a box of their own and long")];
    let mut h = open_paragraph("box_spaces", 0, &texts);
    let goal = extent(&mut h, indented).1;
    let p = word(&mut h, "more");
    click(&mut h, p);
    let [_, low, high, _] = frame_corners(&mut h);
    let (from, zoom) = (low + (high - low) / 2.0, (on_page(&mut h, 0, 1.0, 0.0) - on_page(&mut h, 0, 0.0, 0.0)).x);
    // Released 4 beside the goal.
    let to = on_page(&mut h, 0, goal + 4.0, 338.0).x + 10.0_f32.max(0.3 * 12.0 * zoom);
    drag(&mut h, from, &[from + vec2(-20.0, 0.0), Pos2::new(to, from.y)]);
    settle(&mut h);
    let s = scene(&mut h, 0);
    let line = (0..s.lines.len()).find(|l| s.box_width(*l).is_some()).expect("a box");
    let right = start_of_line(&mut h, 0, line).0 + s.box_width(line).unwrap();
    assert!((right - goal).abs() < 0.1, "{right}, not {goal}");
}

/// Bottom left, bottom right, top right and top left of the frame around text.
fn frame_corners(h: &mut Ui) -> [Pos2; 4] {
    let app = app(h);
    let page = app.selected.as_ref().unwrap().page;
    let letters = app.placement().unwrap().quad;
    let frame = app.text_frame().unwrap_or(letters);
    frame.map(|p| app.screen_pos(page, p).unwrap())
}

#[test]
fn every_corner_resizes_the_letters() {
    for rotate in [0, 90] {
        let place = if rotate == 0 { "1 0 0 1 200 442" } else { "0 1 -1 0 400 200" };
        let content = format!("BT /F1 12 Tf {place} Tm (One two three four) Tj ET\n");
        let mut h = open_pages("corners", rotate, &[content], None);
        let line = 400.0;
        let p = on_page(&mut h, 0, 205.0, line - 4.0);
        click(&mut h, p);
        for corner in 0..4 {
            let c = frame_corners(&mut h);
            let out = vec2(if corner == 1 || corner == 2 { 40.0 } else { -40.0 }, if corner < 2 { 20.0 } else { -20.0 });
            let opposite = |h: &mut Ui| app(h).placement().unwrap().quad[(corner + 2) % 4];
            let (before, size) = (opposite(&mut h), scene(&mut h, 0).lines[0].size);
            drag(&mut h, c[corner], &[c[corner] + out / 2.0, c[corner] + out]);
            settle(&mut h);
            if rotate == 0 && corner == 1 {
                shot(&mut h, "33_corner");
            }
            let (after, larger) = (opposite(&mut h), scene(&mut h, 0).lines[0].size);
            assert!(larger > 1.15 * size && larger < 2.0 * size, "corner {corner}: {size} → {larger}");
            assert!((before.0 - after.0).abs() < 0.1 && (before.1 - after.1).abs() < 0.1, "the opposite corner stays");
            assert_eq!(trimmed(&mut h), ["One two three four"]);
            app(&mut h).undo();
            settle(&mut h);
            assert!(near(scene(&mut h, 0).lines[0].size, 12.0), "one undo step");
            let p = on_page(&mut h, 0, 205.0, line - 4.0);
            keys(&mut h, Key::Escape, 1);
            click(&mut h, p);
        }
    }
}

#[test]
fn lines_that_are_added_to_a_box_belong_to_it() {
    let mut h = open_paragraph("box_more", 0, &[(72.0, 700.0, 12.0, "Above")]);
    click_button(&mut h, "Add");
    click_button(&mut h, "Text");
    let at = on_page(&mut h, 0, 100.0, 300.0);
    click(&mut h, at);
    type_slowly(&mut h, "Some new text");
    // Pulling a side while typing gives it a width.
    pull_right_side_to(&mut h, 400.0);
    keys(&mut h, Key::Enter, 1);
    // More text, some time later.
    type_at_end(&mut h, "text", " that goes on. And on 12 times, Until it needs a second line and after that Even a third one, because it is so long that Two are not enough.");
    keys(&mut h, Key::Enter, 1);
    let now = trimmed(&mut h);
    assert!(now.len() > 3, "{now:#?}");
    assert_eq!(selected_text(&mut h), now[1..], "all of it is selected");
    let s = scene(&mut h, 0);
    assert!((1..now.len()).all(|l| s.box_width(l).is_some()), "every line knows its box");
    keys(&mut h, Key::Escape, 1);
    assert_eq!(clicked(&mut h, "third"), now[1..]);
}

#[test]
fn a_line_without_a_mark_still_belongs_to_the_box_above() {
    // The box is 200 wide, and only its first line says so.
    let page = |below: &str| {
        let marked = "/EdBox1_16667 MP\nBT /F1 12 Tf 72 700 Td (Eins zwei drei, Vier und Zehn) Tj ET\n";
        marked.to_string() + &text(72.0, 686.0, below)
    };
    for (below, is_one) in [("Unterbrechung", true), ("Kurz", false)] {
        let mut h = open_pages("box_unmarked", 0, &[page(below)], None);
        app(&mut h).granularity = Granularity::Paragraph;
        assert_eq!(clicked(&mut h, "Eins").len(), if is_one { 2 } else { 1 }, "{below}");
    }
}

#[test]
fn a_corner_resizes_while_typing() {
    let mut h = open_paragraph("corner_typing", 0, &[(72.0, 700.0, 12.0, "Above")]);
    click_button(&mut h, "Add");
    click_button(&mut h, "Text");
    let at = on_page(&mut h, 0, 100.0, 300.0);
    click(&mut h, at);
    type_slowly(&mut h, "Some new text");
    let from = frame_corners(&mut h)[1];
    drag(&mut h, from, &[from + vec2(30.0, 15.0), from + vec2(60.0, 30.0)]);
    shot(&mut h, "34_corner_typing");
    type_slowly(&mut h, " here");
    keys(&mut h, Key::Enter, 1);
    assert_eq!(trimmed(&mut h)[1..], ["Some new text here"]);
    let size = scene(&mut h, 0).lines[1].size;
    assert!(size > 15.0 && size < 24.0, "{size}");
}

#[test]
fn a_click_on_a_grip_keeps_the_selection() {
    let mut h = open_paragraph("grip_click", 0, &[(72.0, 700.0, 12.0, "Some text")]);
    let selected = clicked(&mut h, "Some");
    assert_eq!(selected, ["Some text"]);
    let c = frame_corners(&mut h);
    for at in [c[0], c[1], c[2], c[3], c[1] + (c[2] - c[1]) / 2.0] {
        click(&mut h, at);
        assert_eq!(selected_text(&mut h), selected, "{at:?}");
    }
    let elsewhere = on_page(&mut h, 0, 300.0, 400.0);
    click(&mut h, elsewhere);
    assert!(app(&mut h).selected.is_none());
}

/// Pull the right side of the frame until the text can go as far as `x`.
fn pull_right_side_to(h: &mut Ui, x: f64) {
    let [_, low, high, _] = frame_corners(h);
    let from = low + (high - low) / 2.0;
    let zoom = (on_page(h, 0, 1.0, 0.0) - on_page(h, 0, 0.0, 0.0)).x;
    let to = Pos2::new(on_page(h, 0, x, 0.0).x + 10.0_f32.max(0.3 * 12.0 * zoom), from.y);
    drag(h, from, &[from + (to - from) / 2.0, to]);
    settle(h);
}

/// Drag from a place on the page by some points to the right.
fn pull(h: &mut Ui, x: f64, y: f64, by: f32) {
    let from = on_page(h, 0, x, y);
    let zoom = (on_page(h, 0, x + 1.0, y) - from).x;
    drag(h, from, &[from + vec2(by * zoom / 2.0, 0.0), from + vec2(by * zoom, 0.0)]);
    settle(h);
}

#[test]
fn pulling_the_side_of_a_paragraph_breaks_its_lines_again() {
    let mut h = open_paragraph("box_side", 0, &PARAGRAPH);
    let right = extent(&mut h, PARAGRAPH[0].3).1;
    let p = word(&mut h, "few");
    click(&mut h, p);
    shot(&mut h, "28_box");
    // The frame is a little beside the text.
    pull(&mut h, right + 8.0, 160.0, -100.0);
    shot(&mut h, "29_narrow_box");
    let now = trimmed(&mut h);
    assert_eq!(now.len(), 5, "{now:#?}");
    assert_eq!(now[..now.len() - 1].join(" "), PARAGRAPH[..3].iter().map(|p| p.3).collect::<Vec<_>>().join(" "));
    for line in &now[..now.len() - 1] {
        let (x0, x1, _) = extent(&mut h, line);
        assert!(near(x0, 72.0) && x1 < right - 99.0, "{line}: {x0} {x1}");
    }
    assert!(scene(&mut h, 0).lines.iter().all(|l| near(l.size, 12.0)), "the letters keep their size");
    assert_eq!(selected_text(&mut h).len(), now.len() - 1, "it stays selected as a whole");
    app(&mut h).undo();
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3), "one undo step");
    // The left side moves the start of the lines.
    let p = word(&mut h, "few");
    click(&mut h, p);
    pull(&mut h, 72.0 - 8.0, 160.0, 60.0);
    let now = trimmed(&mut h);
    let (x0, x1, _) = extent(&mut h, &now[1]);
    assert!(now.len() == 4 && near(x0, 132.0) && x1 < right + 1.0, "{x0} {x1} {now:#?}");
}

#[test]
fn a_text_box_keeps_its_width_after_saving() {
    let mut h = open_paragraph("box_saved", 0, &[(72.0, 700.0, 12.0, "One two three")]);
    let p = word(&mut h, "One");
    click(&mut h, p);
    // Clicking beside the text selects it as well.
    let empty = on_page(&mut h, 0, 300.0, 138.0);
    keys(&mut h, Key::Escape, 1);
    assert!(app(&mut h).selected.is_none());
    click(&mut h, empty);
    assert_eq!(selected_text(&mut h), ["One two three"]);
    pull_right_side_to(&mut h, 160.0);
    assert_eq!(trimmed(&mut h), ["One two three"], "160 is wide enough");
    let bytes = app(&mut h).open.as_ref().unwrap().pdf.to_bytes().unwrap();
    let path = std::env::temp_dir().join(format!("rusticpdf-box_again-{}.pdf", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let mut h = open_page(path);
    app(&mut h).granularity = Granularity::Paragraph;
    type_at_end(&mut h, "three", " four five six");
    keys(&mut h, Key::Enter, 1);
    let now = trimmed(&mut h);
    assert_eq!(now, ["One two three", "four five six"]);
    // Narrow lines belong together, too, and a box can become wider again.
    let p = word(&mut h, "five");
    assert_eq!(clicked(&mut h, "five"), now);
    assert!(app(&mut h).page_area().contains(p));
    pull(&mut h, 160.0 + 8.0, 145.0, 200.0);
    assert_eq!(trimmed(&mut h), ["One two three four five six"]);
}

#[test]
fn a_box_can_be_pulled_while_typing() {
    let mut h = open_paragraph("box_typing", 0, &[(72.0, 700.0, 12.0, "Above")]);
    click_button(&mut h, "Add");
    click_button(&mut h, "Text");
    let at = on_page(&mut h, 0, 100.0, 300.0);
    click(&mut h, at);
    type_slowly(&mut h, "Some new text in a box");
    shot(&mut h, "30_typing_box");
    pull_right_side_to(&mut h, 188.0);
    shot(&mut h, "31_typing_narrow_box");
    let now = trimmed(&mut h);
    assert!(now.len() > 2 && now[1].starts_with("Some new"), "{now:#?}");
    // Typing just goes on.
    type_slowly(&mut h, " here");
    keys(&mut h, Key::Enter, 1);
    let now = trimmed(&mut h);
    assert_eq!(now[1..].join(" "), "Some new text in a box here");
    assert_eq!(clicked(&mut h, "Some"), now[1..]);
}

#[test]
fn a_box_gets_wider_with_its_text_until_a_line_is_full() {
    let mut h = open_paragraph("box_grows", 0, &[(72.0, 700.0, 12.0, "One two")]);
    let p = word(&mut h, "One");
    click(&mut h, p);
    // Between the end of the text and the right side of the frame, on the screen.
    let beside = |h: &mut Ui, text: &str| {
        let end = extent(h, text).1;
        frame_corners(h)[1].x - on_page(h, 0, end, 0.0).x
    };
    let is_close = |by: f32| (5.0..16.0).contains(&by);
    let by = beside(&mut h, "One two");
    assert!(is_close(by), "selected: {by}");
    type_at_end(&mut h, "two", " three four");
    let by = beside(&mut h, "One two three four");
    assert!(is_close(by), "typing: {by}");
    // A click on the grip right behind the last letter is for the cursor.
    keys(&mut h, Key::Home, 1);
    let [_, low, high, _] = frame_corners(&mut h);
    click(&mut h, low + (high - low) / 2.0);
    type_slowly(&mut h, " five");
    assert_eq!(trimmed(&mut h), ["One two three four five"]);
    // It ends at the margin, 595 - 72 = 523, and stays there.
    type_slowly(&mut h, &" and many more words".repeat(5));
    let now = trimmed(&mut h);
    assert_eq!(now.len(), 2, "{now:#?}");
    let by = frame_corners(&mut h)[1].x - on_page(&mut h, 0, 523.0, 0.0).x;
    assert!(is_close(by), "full: {by}");
}

#[test]
fn larger_letters_do_not_make_the_box_wider_than_the_text() {
    let mut h = open_paragraph("box_larger", 0, &[(72.0, 700.0, 12.0, "One two three")]);
    let p = word(&mut h, "One");
    click_twice(&mut h, p);
    let from = frame_corners(&mut h)[1];
    drag(&mut h, from, &[from + vec2(30.0, 15.0), from + vec2(60.0, 30.0)]);
    keys(&mut h, Key::Enter, 1);
    let s = scene(&mut h, 0);
    assert!(s.lines[0].size > 13.0 && s.box_width(0).is_none(), "{} {:?}", s.lines[0].size, s.box_width(0));
}

#[test]
fn a_list_can_be_made_narrower() {
    let texts = [
        (72.0, 700.0, 12.0, "1. Apples and pears from the garden"),
        (72.0, 685.0, 12.0, "2. Bread and butter from the baker"),
    ];
    let mut h = open_paragraph("box_list", 0, &texts);
    assert_eq!(clicked(&mut h, "Apples").len(), 2);
    let right = app(&mut h).placement().unwrap().quad[1].0;
    pull_right_side_to(&mut h, right - 60.0);
    let now = trimmed(&mut h);
    assert!(now.len() > 2 && now[0].starts_with("1. Apples") && now.iter().any(|l| l.starts_with("2. Bread")), "{now:#?}");
    assert_eq!(clicked(&mut h, "Bread"), now, "still one list");
}

#[test]
fn a_box_grows_with_its_letters_and_works_on_turned_pages() {
    for rotate in [0, 90] {
        // Upright on both, and starts at (100, 200) as displayed.
        let place = if rotate == 0 { "1 0 0 1 100 642" } else { "0 1 -1 0 200 100" };
        let start = if rotate == 0 { (100.0, 642.0) } else { (200.0, 100.0) };
        let content = format!("BT /F1 12 Tf {place} Tm (One two three four) Tj ET\n");
        let mut h = open_pages("box_turned", rotate, &[content], None);
        let p = on_page(&mut h, 0, 105.0, 196.0);
        click(&mut h, p);
        pull_right_side_to(&mut h, 160.0);
        assert_eq!(trimmed(&mut h), ["One two", "three four"], "turned by {rotate}");
        app(&mut h).apply("Resize", rusticpdf::geom::Affine::scale(2.0, 2.0).around(start));
        app(&mut h).finish_adjust();
        let s = scene(&mut h, 0);
        assert!(near(s.lines[0].size, 24.0) && (s.box_width(0).unwrap() - 120.0).abs() < 2.0, "{:?}", s.box_width(0));
    }
}

fn picture_file(name: &str, picture: &image::DynamicImage) -> PathBuf {
    let path = std::env::temp_dir().join(format!("rusticpdf-{}-{name}", std::process::id()));
    picture.save(&path).unwrap();
    path
}

#[test]
fn pictures_can_be_added() {
    // Red on the left, half transparent blue on the right.
    let pixels = image::RgbaImage::from_fn(400, 200, |x, _| {
        image::Rgba(if x < 200 { [255, 0, 0, 255] } else { [0, 0, 255, 128] })
    });
    let png = image::DynamicImage::ImageRgba8(pixels);
    let jpg = image::DynamicImage::ImageRgb8(png.to_rgb8());
    for (name, picture, right) in [("a.png", &png, [127, 127, 255]), ("a.jpg", &jpg, [0, 0, 255])] {
        for rotate in [0, 90] {
            let mut h = open_texts("picture", rotate, &[(200.0, 830.0, 8.0, "Something")]);
            let file = picture_file(name, picture);
            app(&mut h).add_picture(&file);
            std::fs::remove_file(file).unwrap();
            settle(&mut h);
            assert_eq!(app(&mut h).message_text(), None);
            let s = scene(&mut h, 0);
            assert_eq!(s.pictures.len(), 1);
            let sel = Selection::Picture(0);
            assert_eq!(app(&mut h).selected.as_ref().unwrap().sel, sel);
            assert!(s.angle(&sel).abs() < 1e-6);
            let q = s.quad(&sel);
            let side = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1);
            assert!((side(q[0], q[1]) - 300.0).abs() < 0.01 && (side(q[1], q[2]) - 150.0).abs() < 0.01, "{q:?}");
            if rotate == 0 {
                shot(&mut h, &format!("27_{name}"));
            }
            let pdf = &app(&mut h).open.as_ref().unwrap().pdf;
            let (bytes, size) = (pdf.to_bytes().unwrap(), pdf.page_box(s.page).size());
            let px = [size.0 as f32, size.1 as f32];
            let view = rusticpdf::pdfium::View { page_px: px, origin: [0.0; 2], size: px.map(|v| v as u32) };
            let image = ENGINE.run(move |p| p.render(&bytes, 0, view)).unwrap();
            let v = s.page_box.to_view().apply(s.center(&sel));
            for (dx, want) in [(-70.0, [255, 0, 0]), (70.0, right)] {
                let i = (v.1 as usize * image.size[0] as usize + (v.0 + dx) as usize) * 4;
                let got = &image.rgba[i..i + 3];
                assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 12), "{name} {rotate} {dx}: {got:?}");
            }
            app(&mut h).undo();
            assert!(scene(&mut h, 0).pictures.is_empty() && !dirty(&mut h));
        }
    }
}

#[test]
fn a_file_that_is_no_picture_is_refused() {
    let mut h = start(Some("chrome.pdf"));
    let path = std::env::temp_dir().join(format!("rusticpdf-fake-{}.png", std::process::id()));
    std::fs::write(&path, "not a picture").unwrap();
    app(&mut h).add_picture(&path);
    std::fs::remove_file(path).unwrap();
    assert!(app(&mut h).message_text().unwrap().starts_with("Could not add"));
    assert!(!dirty(&mut h));
}

#[test]
fn paragraphs_are_selected_by_default_and_lines_wrap_with_single_letters() {
    let mut h = open_texts("letters", 0, &PARAGRAPH);
    let settings = App::new(&h.ctx, ENGINE.clone(), Settings::default());
    assert_eq!(settings.granularity, Granularity::Paragraph);
    app(&mut h).granularity = Granularity::Letter;
    type_at_end(&mut h, "wrapped", " nicely");
    keys(&mut h, Key::Enter, 1);
    let now = trimmed(&mut h);
    assert_eq!(now[0], PARAGRAPH[0].3);
    assert_eq!(now[1], "nicely at the edge of a column by the program that wrote", "{now:#?}");
    assert_eq!(now[2], "the file, and it ends here.");
}

fn open_paragraph<'a>(name: &str, rotate: i32, texts: &[(f64, f64, f64, &str)]) -> Ui<'a> {
    let mut h = open_texts(name, rotate, texts);
    app(&mut h).granularity = Granularity::Paragraph;
    h
}

fn selected_text(h: &mut Ui) -> Vec<String> {
    let s = scene(h, 0);
    let sel = app(h).selected.clone().expect("nothing selected").sel;
    s.parts(&sel).into_iter().map(|(l, units)| s.text(l, units).trim_end().to_string()).collect()
}

#[test]
fn a_paragraph_is_selected_moved_and_deleted_as_a_whole() {
    let mut h = open_paragraph("block", 0, &PARAGRAPH);
    let p = word(&mut h, "column");
    click(&mut h, p);
    shot(&mut h, "30_paragraph");
    assert_eq!(selected_text(&mut h), PARAGRAPH[..3].iter().map(|p| p.3).collect::<Vec<_>>());
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
    h.run_steps(90);
    for (_, y, _, text) in &PARAGRAPH[..3] {
        let (x0, _, y1) = extent(&mut h, text);
        assert!((x0 - 82.0).abs() < 0.01 && (y1 - y).abs() < 0.01, "{x0} {y1}");
    }
    assert!((extent(&mut h, PARAGRAPH[3].3).0 - 72.0).abs() < 0.01);
    assert_eq!(selected_text(&mut h).len(), 3, "still selected");
    app(&mut h).set_color([1.0, 0.0, 0.0]);
    app(&mut h).finish_adjust();
    let s = scene(&mut h, 0);
    let red = s.runs.iter().filter(|r| r.color == Some([1.0, 0.0, 0.0])).count();
    assert_eq!(red, 3);
    h.key_press(Key::Delete);
    h.run_steps(3);
    assert_eq!(trimmed(&mut h), [PARAGRAPH[3].3]);
    app(&mut h).undo();
    assert_eq!(trimmed(&mut h).len(), 4);
}

#[test]
fn a_paragraph_is_edited_like_a_text_box() {
    for rotate in [0, 90] {
        let mut h = open_paragraph("box", rotate, &PARAGRAPH);
        let right = extent(&mut h, PARAGRAPH[0].3).1;
        // Behind the last letter of the first line.
        let p = word(&mut h, "few") - if rotate == 0 { vec2(3.0, 0.0) } else { vec2(0.0, 3.0) };
        double_click(&mut h, p);
        keys(&mut h, Key::End, 1);
        type_slowly(&mut h, " test test test test");
        shot(&mut h, &format!("31_box_{rotate}"));
        let now = trimmed(&mut h);
        assert_eq!(
            now,
            [
                "This paragraph has a few lines of text that were wrapped",
                "test test test test at the edge of a column by the program",
                "that wrote the file, and it ends here.",
                "Another paragraph.",
            ]
        );
        for line in &now[..3] {
            assert!(extent(&mut h, line).1 < right + 1.0, "{line} is too long");
        }
        // Two lines further down in the same text.
        keys(&mut h, Key::ArrowDown, 1);
        keys(&mut h, Key::End, 1);
        type_slowly(&mut h, " Really.");
        assert!(trimmed(&mut h).contains(&"that wrote the file, and it ends here. Really.".into()));
        keys(&mut h, Key::Enter, 1);
        assert_eq!(selected_text(&mut h).len(), 3);
        app(&mut h).undo();
        assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3), "one undo step");
    }
}

#[test]
fn deleted_words_are_filled_up_from_below() {
    let mut h = open_paragraph("fill", 0, &PARAGRAPH);
    let p = word(&mut h, "text") - vec2(3.0, 0.0);
    double_click(&mut h, p);
    keys(&mut h, Key::Home, 1);
    keys(&mut h, Key::Delete, "This paragraph has ".len());
    assert_eq!(
        trimmed(&mut h),
        [
            "a few lines of text that were wrapped at the edge of a",
            "column by the program that wrote the file, and it ends",
            "here.",
            "Another paragraph.",
        ]
    );
    // Everything, then something new.
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    type_slowly(&mut h, "New");
    keys(&mut h, Key::Enter, 1);
    assert_eq!(trimmed(&mut h), ["New", "Another paragraph."]);
}

#[test]
fn divided_words_grow_together_inside_a_line() {
    let texts = [
        (72.0, 700.0, 12.0, "This paragraph has forward-looking words and some state-"),
        (72.0, 685.0, 12.0, "ments that were divided at the end of the line, forward-"),
        (72.0, 670.0, 12.0, "looking or not."),
    ];
    let mut h = open_paragraph("divided", 0, &texts);
    let p = word(&mut h, "some") - vec2(3.0, 0.0);
    click_twice(&mut h, p);
    type_slowly(&mut h, "very long ");
    shot(&mut h, "32_divided");
    let now = trimmed(&mut h).join(" ");
    assert!(now.contains("long some statements that"), "{now}");
    assert!(now.contains("line, forward-looking or not.") , "{now}");
    keys(&mut h, Key::Backspace, 10);
    assert_eq!(trimmed(&mut h), texts.map(|t| t.3), "the hyphens are back");
}

// ---- typed line breaks ---------------------------------------------------

fn new_line(h: &mut Ui) {
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    h.run_steps(3);
}

/// Put the cursor in front of a word of a paragraph.
fn cursor_before(h: &mut Ui, text: &str) {
    let p = word(h, text) - vec2(3.0, 0.0);
    click_twice(h, p);
}

#[test]
fn shift_enter_starts_a_new_line() {
    for rotate in [0, 90] {
        let mut h = open_paragraph("break", rotate, &PARAGRAPH);
        let p = word(&mut h, "few") - if rotate == 0 { vec2(3.0, 0.0) } else { vec2(0.0, 3.0) };
        click_twice(&mut h, p);
        new_line(&mut h);
        shot(&mut h, &format!("40_break_{rotate}"));
        let broken = [
            "This paragraph has a",
            "few lines of text that were wrapped at the edge of a",
            "column by the program that wrote the file, and it ends",
            "here.",
            "Another paragraph.",
        ];
        assert_eq!(trimmed(&mut h), broken);
        for (line, y) in broken.iter().zip([700.0, 685.0, 670.0, 655.0]) {
            let (x0, _, baseline) = extent(&mut h, line);
            assert!((x0 - 72.0).abs() < 0.01 && (baseline - y).abs() < 0.01, "{line}: {x0} {baseline}");
        }
        // The cursor is at the start of the new line.
        type_slowly(&mut h, "very ");
        assert_eq!(trimmed(&mut h)[1], "very few lines of text that were wrapped at the edge of a");
        keys(&mut h, Key::Backspace, 5);
        assert_eq!(trimmed(&mut h), broken);
        keys(&mut h, Key::Enter, 1);
        assert_eq!(trimmed(&mut h), broken, "Enter alone finishes");
        app(&mut h).undo();
        assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3), "one undo step");
    }
}

#[test]
fn a_new_line_can_be_taken_back() {
    let mut h = open_paragraph("unbreak", 0, &PARAGRAPH);
    cursor_before(&mut h, "few");
    new_line(&mut h);
    keys(&mut h, Key::Backspace, 1);
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3));
    // Between the letters of a word, and with a selection.
    keys(&mut h, Key::ArrowRight, 1);
    new_line(&mut h);
    assert_eq!(trimmed(&mut h)[..2], ["This paragraph has a f", "ew lines of text that were wrapped at the edge of a"]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    new_line(&mut h);
    type_slowly(&mut h, "New");
    keys(&mut h, Key::Enter, 1);
    assert_eq!(trimmed(&mut h), ["New", "Another paragraph."]);
    assert!((extent(&mut h, "New").2 - 685.0).abs() < 0.01, "below an empty line");
}

#[test]
fn empty_lines_can_be_typed() {
    let mut h = open_paragraph("empty", 0, &PARAGRAPH);
    // At the end of the paragraph.
    let p = word(&mut h, "file,");
    double_click(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    new_line(&mut h);
    shot(&mut h, "41_empty_line");
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3), "nothing invisible is written");
    type_slowly(&mut h, "Kind regards");
    let y = extent(&mut h, "Kind regards");
    assert!((y.0 - 72.0).abs() < 0.01 && (y.2 - 640.0).abs() < 0.01, "{y:?}");
    // Up into the empty line.
    keys(&mut h, Key::ArrowUp, 1);
    type_slowly(&mut h, "x");
    assert!((extent(&mut h, "x").2 - 655.0).abs() < 0.01);
    keys(&mut h, Key::ArrowUp, 1);
    keys(&mut h, Key::End, 1);
    type_slowly(&mut h, "!");
    assert_eq!(trimmed(&mut h)[2..5], ["file, and it ends here.!", "x", "Kind regards"]);
    keys(&mut h, Key::Enter, 1);
    let bytes = app(&mut h).open.as_ref().unwrap().pdf.to_bytes().unwrap();
    let saved = Pdf::open(&bytes, &ENGINE).unwrap();
    let s = Scene::build(&saved, saved.pages()[0], &ENGINE.std_widths);
    assert_eq!(s.lines.len(), 6);
}

#[test]
fn a_new_line_at_the_edge_of_a_line_keeps_the_others() {
    // In front of the first word of a line, and behind the last one of the line above.
    for at_end in [false, true] {
        let mut h = open_paragraph("edge", 0, &PARAGRAPH);
        if at_end {
            cursor_before(&mut h, "few");
            keys(&mut h, Key::End, 1);
        } else {
            cursor_before(&mut h, "at the");
            keys(&mut h, Key::Home, 1);
        }
        new_line(&mut h);
        assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3));
        type_slowly(&mut h, "So ");
        assert_eq!(trimmed(&mut h)[0], PARAGRAPH[0].3);
        assert!(trimmed(&mut h)[1].starts_with("So at the edge"), "{:#?}", trimmed(&mut h));
    }
}

#[test]
fn new_lines_work_in_single_lines_and_new_text() {
    let texts = [(72.0, 700.0, 12.0, "Street and city"), (72.0, 600.0, 12.0, "Something else")];
    let mut h = open_texts("single_break", 0, &texts);
    let p = word(&mut h, "city") - vec2(3.0, 0.0);
    click_twice(&mut h, p);
    new_line(&mut h);
    assert_eq!(trimmed(&mut h), ["Street and", "city", "Something else"]);
    let y = extent(&mut h, "city").2;
    assert!((y - 685.6).abs() < 0.01, "{y}");
    keys(&mut h, Key::Enter, 1);
    keys(&mut h, Key::Escape, 1);

    h.get_by_label("Add").click();
    h.run_steps(3);
    h.get_by_label("Text").click();
    h.run_steps(3);
    let at = app(&mut h).page_area().center();
    click(&mut h, at);
    type_slowly(&mut h, "One");
    new_line(&mut h);
    type_slowly(&mut h, "Two");
    keys(&mut h, Key::Enter, 1);
    let now = trimmed(&mut h);
    assert_eq!(now[now.len() - 2..], ["One", "Two"]);
    assert!((extent(&mut h, "One").0 - extent(&mut h, "Two").0).abs() < 0.01);
}

#[test]
fn justified_text_can_be_broken() {
    let mut h = start(Some("chrome.pdf"));
    app(&mut h).granularity = Granularity::Paragraph;
    let first = trimmed(&mut h)[1].clone();
    let left = extent(&mut h, &first).0;
    cursor_before(&mut h, "brown");
    cursor_before(&mut h, "brown");
    new_line(&mut h);
    shot(&mut h, "42_justified_break");
    let now = trimmed(&mut h);
    assert_eq!(now[1], "The quick");
    assert!(now[2].starts_with("brown fox"), "{now:#?}");
    assert!((extent(&mut h, &now[2]).0 - left).abs() < 0.01);
}

#[test]
fn a_right_click_on_text_offers_to_paste_and_a_new_line() {
    for granularity in [Granularity::Paragraph, Granularity::Word] {
        let mut h = open_texts("text_menu", 0, &PARAGRAPH);
        app(&mut h).granularity = granularity;
        app(&mut h).can_paste = || true;
        let few = word(&mut h, "few") - vec2(3.0, 0.0);
        right_click(&mut h, few);
        shot(&mut h, "43_text_menu");
        h.get_by_label_contains("Paste").click();
        h.step();
        let commands = &h.output().viewport_output[&egui::ViewportId::ROOT].commands;
        let asked = commands.contains(&egui::ViewportCommand::RequestPaste);
        h.step();
        let commands = &h.output().viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(asked || commands.contains(&egui::ViewportCommand::RequestPaste));
        // This is what the windowing library answers.
        h.event(Event::Paste("quite ".into()));
        h.run_steps(4);
        assert!(h.query_by_label_contains("Paste").is_none(), "the menu is closed");
        assert!(trimmed(&mut h)[0].starts_with("This paragraph has a quite few"), "{:#?}", trimmed(&mut h));

        let few = word(&mut h, "few") - vec2(3.0, 0.0);
        right_click(&mut h, few);
        h.get_by_label_contains("Add new line").click();
        h.run_steps(5);
        let now = trimmed(&mut h);
        assert_eq!(now[0], "This paragraph has a quite", "{now:#?}");
        assert!(now[1].starts_with("few lines of text"), "{now:#?}");

        // Without text in the clipboard there is nothing to paste.
        app(&mut h).can_paste = || false;
        right_click(&mut h, few);
        assert!(h.query_by_label_contains("Paste").is_none() && h.query_by_label_contains("Add new line").is_some());
        // Escape closes the menu, but does not throw away the text.
        keys(&mut h, Key::Escape, 1);
        h.run_steps(3);
        assert!(h.query_by_label_contains("Add new line").is_none());
        assert_eq!(trimmed(&mut h), now);
        keys(&mut h, Key::Enter, 1);
        assert_eq!(trimmed(&mut h), now);
    }
}

#[test]
fn pasting_replaces_the_selection_and_keeps_its_lines() {
    let mut h = open_paragraph("paste", 0, &PARAGRAPH);
    app(&mut h).can_paste = || true;
    let few = word(&mut h, "few");
    cursor_before(&mut h, "few");
    for _ in 0..3 {
        h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
        h.run_steps(2);
    }
    // On the selection the right-click leaves it as it is.
    right_click(&mut h, few);
    h.get_by_label_contains("Paste").click();
    h.step();
    h.event(Event::Paste("one\r\ntwo\nthree\n".into()));
    h.run_steps(4);
    let now = trimmed(&mut h);
    assert_eq!(now[..2], ["This paragraph has a one", "two"], "{now:#?}");
    assert!(now[2].starts_with("three lines of text"), "{now:#?}");
    // Copied text has normal line ends.
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    h.event(Event::Copy);
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(t) => Some(t.clone()),
        _ => None,
    });
    assert!(copied.unwrap().starts_with("This paragraph has a one\ntwo\nthree lines"));
}

#[test]
fn a_right_click_elsewhere_finishes_typing() {
    let mut h = open_paragraph("elsewhere", 0, &PARAGRAPH);
    cursor_before(&mut h, "few");
    type_slowly(&mut h, "very ");
    let p = word(&mut h, "Another");
    right_click(&mut h, p);
    assert!(dirty(&mut h), "the first text is finished");
    h.get_by_label_contains("Add new line").click();
    h.run_steps(5);
    keys(&mut h, Key::Enter, 1);
    // Nothing happens where there is no text.
    let empty = p + vec2(0.0, 150.0);
    right_click(&mut h, empty);
    assert!(h.query_by_label_contains("Add new line").is_none() && app(&mut h).selected.is_none());
}

// ---- copying and pasting -------------------------------------------------

/// Text that was put into the clipboard in the last frame.
fn copied(h: &Ui) -> Option<String> {
    h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(t) => Some(t.clone()),
        _ => None,
    })
}

fn asks_to_paste(h: &Ui) -> bool {
    h.output().viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::RequestPaste)
}

fn ctrl_key(key: Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL }
}

/// Copy with Ctrl, or do what the windowing library makes of ⌘.
fn copy(h: &mut Ui, ctrl: bool) -> Option<String> {
    if ctrl {
        h.event(ctrl_key(Key::C));
    } else {
        h.event(Event::Copy);
    }
    h.step();
    copied(h)
}

/// Click an entry of the menu and return what it copies.
fn copy_from_menu(h: &mut Ui, label: &str) -> Option<String> {
    let p = h.get_by_label_contains(label).rect().center();
    h.event(Event::PointerMoved(p));
    h.step();
    // One event for each frame, so that the output is the one of the click.
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    copied(h)
}

const DIVIDED: [(f64, f64, f64, &str); 4] = [
    (72.0, 700.0, 12.0, "This paragraph has forward-looking words and some state-"),
    (72.0, 685.0, 12.0, "ments that were divided at the end of the line, forward-"),
    (72.0, 670.0, 12.0, "looking or not."),
    (72.0, 600.0, 12.0, "Another paragraph."),
];
const JOINED: &str = "This paragraph has forward-looking words and some statements \
    that were divided at the end of the line, forward-looking or not.";

#[test]
fn selected_text_is_copied_with_the_keyboard() {
    let mut h = open_paragraph("copy", 0, &DIVIDED);
    for ctrl in [false, cfg!(target_os = "macos")] {
        for (granularity, text) in [
            (Granularity::Paragraph, JOINED),
            (Granularity::Line, DIVIDED[1].3),
            (Granularity::Word, "divided"),
        ] {
            keys(&mut h, Key::Escape, 1);
            app(&mut h).granularity = granularity;
            assert_eq!(copy(&mut h, ctrl), None, "nothing is selected");
            let p = word(&mut h, "divided");
            click(&mut h, p);
            assert_eq!(copy(&mut h, ctrl).as_deref(), Some(text));
        }
    }
    assert!(!dirty(&mut h));
}

#[test]
fn marked_text_is_copied_while_typing() {
    let mut h = open_paragraph("copy_marked", 0, &DIVIDED);
    // From one line into the next, with the mouse.
    let (from, to) = (word(&mut h, "some") - vec2(3.0, 0.0), word(&mut h, "that were") - vec2(3.0, 0.0));
    double_click(&mut h, from);
    drag(&mut h, from, &[from + vec2(20.0, 0.0), to]);
    shot(&mut h, "44_marked");
    for ctrl in [false, cfg!(target_os = "macos")] {
        assert_eq!(copy(&mut h, ctrl).as_deref(), Some("some statements "));
    }
    // The menu leaves the marked text as it is.
    let on_it = word(&mut h, "some");
    right_click(&mut h, on_it);
    shot(&mut h, "45_copy_menu");
    assert_eq!(copy_from_menu(&mut h, "Copy").as_deref(), Some("some statements "));
    h.run_steps(3);
    assert!(h.query_by_label_contains("Copy").is_none(), "the menu is closed");
    // And typing goes on: the marked text is replaced.
    type_slowly(&mut h, "x ");
    assert!(trimmed(&mut h)[0].contains("words and x that were"), "{:#?}", trimmed(&mut h));
}

#[test]
fn the_menu_copies_what_a_click_would_select() {
    for (granularity, label, text) in [
        (Granularity::Paragraph, "Copy paragraph", JOINED),
        (Granularity::Line, "Copy line", DIVIDED[1].3),
        (Granularity::Word, "Copy word", "divided"),
    ] {
        let mut h = open_texts("copy_menu", 0, &DIVIDED);
        app(&mut h).granularity = granularity;
        let p = word(&mut h, "divided");
        right_click(&mut h, p);
        assert_eq!(copy_from_menu(&mut h, label).as_deref(), Some(text));
        keys(&mut h, Key::Enter, 1);
        assert!(!dirty(&mut h));
    }
}

#[test]
fn ctrl_v_asks_for_the_clipboard() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut h = open_paragraph("ctrl_v", 0, &PARAGRAPH);
    cursor_before(&mut h, "few");
    h.event(ctrl_key(Key::V));
    h.step();
    assert!(asks_to_paste(&h));
    h.event(Event::Paste("very ".into()));
    h.run_steps(3);
    assert!(trimmed(&mut h)[0].starts_with("This paragraph has a very few"));
}

#[test]
fn text_is_pasted_where_the_pointer_is() {
    let mut h = open_paragraph("paste_at", 0, &PARAGRAPH);
    // On an empty place it is new text.
    let empty = word(&mut h, "Another") + vec2(0.0, 200.0);
    h.event(Event::PointerMoved(empty));
    h.step();
    h.event(Event::Paste("First\nSecond".into()));
    h.run_steps(4);
    keys(&mut h, Key::Enter, 1);
    let now = trimmed(&mut h);
    assert_eq!(now[now.len() - 2..], ["First", "Second"]);
    let p = word(&mut h, "First");
    assert!((p.y - empty.y).abs() < 8.0 && (p.x - empty.x).abs() < 12.0, "{p:?} {empty:?}");
    app(&mut h).undo();
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3), "one undo step");
    // On text it goes into that.
    let few = word(&mut h, "few") - vec2(3.0, 0.0);
    h.event(Event::PointerMoved(few));
    h.step();
    h.event(Event::Paste("very ".into()));
    h.run_steps(4);
    keys(&mut h, Key::Enter, 1);
    assert!(trimmed(&mut h)[0].starts_with("This paragraph has a very few"), "{:#?}", trimmed(&mut h));
    app(&mut h).undo();
    // Without the pointer on a page, in the middle of the page.
    h.event(Event::PointerMoved(Pos2::new(1100.0, 500.0)));
    h.step();
    h.event(Event::Paste("Middle".into()));
    h.run_steps(4);
    keys(&mut h, Key::Enter, 1);
    assert_eq!(trimmed(&mut h).last().unwrap(), "Middle");
}

#[test]
fn text_pasted_without_a_place_stays_out_of_other_text() {
    let mut h = open_paragraph("paste_middle", 0, &PARAGRAPH);
    let page = scene(&mut h, 0).page;
    let seen = app(&mut h).page_rect(page).unwrap().intersect(app(&mut h).page_area());
    let (x, y) = {
        let at = (seen.center() - app(&mut h).page_rect(page).unwrap().min) / 1.2;
        (at.x as f64, 842.0 - at.y as f64)
    };
    let mut h = open_paragraph("paste_middle", 0, &[(x - 60.0, y - 4.0, 12.0, "Text in the middle of it")]);
    h.event(Event::PointerMoved(Pos2::new(1100.0, 500.0)));
    h.step();
    h.event(Event::Paste("New".into()));
    h.run_steps(4);
    keys(&mut h, Key::Enter, 1);
    let mut now = trimmed(&mut h);
    now.sort();
    assert_eq!(now, ["New", "Text in the middle of it"]);
}

#[test]
fn the_menu_pastes_new_text_on_an_empty_place() {
    let mut h = open_paragraph("paste_menu", 0, &PARAGRAPH);
    let empty = word(&mut h, "Another") + vec2(100.0, 200.0);
    // There is nothing to paste yet.
    right_click(&mut h, empty);
    assert!(h.query_by_label_contains("Paste").is_none() && h.query_by_label("Rotate page left").is_some());
    h.key_press(Key::Escape);
    settle(&mut h);
    app(&mut h).can_paste = || true;
    right_click(&mut h, empty);
    shot(&mut h, "46_paste_menu");
    assert!(h.query_by_label_contains("Copy").is_none() && h.query_by_label_contains("Add new line").is_none());
    // A click elsewhere only closes it.
    click(&mut h, empty + vec2(-150.0, 100.0));
    h.run_steps(3);
    assert!(h.query_by_label_contains("Paste").is_none() && !dirty(&mut h));
    right_click(&mut h, empty);
    copy_from_menu(&mut h, "Paste");
    assert!(asks_to_paste(&h));
    h.event(Event::Paste("New".into()));
    h.run_steps(4);
    keys(&mut h, Key::Enter, 1);
    assert_eq!(trimmed(&mut h).last().unwrap(), "New");
    let p = word(&mut h, "New");
    assert!((p - empty).length() < 14.0, "not where the menu entry was: {p:?} {empty:?}");
}

/// Half red and half see-through, 200 × 100 pixels.
fn clipboard_picture() -> egui::ColorImage {
    let half = |i: usize| if i % 200 < 100 { egui::Color32::RED } else { egui::Color32::TRANSPARENT };
    egui::ColorImage::new([200, 100], (0..200 * 100).map(half).collect())
}

/// Where the middle of the last picture of a page is on the screen, and its width.
fn last_picture(h: &mut Ui, page: usize) -> (Pos2, f64) {
    let s = scene(h, page);
    let sel = Selection::Picture(s.pictures.len() - 1);
    let q = s.quad(&sel);
    let width = (q[0].0 - q[1].0).hypot(q[0].1 - q[1].1);
    (app(h).screen_pos(s.page, s.center(&sel)).unwrap(), width)
}

fn paste_picture(h: &mut Ui) {
    h.event(Event::PasteImage(Arc::new(clipboard_picture())));
    h.run_steps(4);
}

#[test]
fn a_picture_is_pasted_where_the_pointer_is() {
    let mut h = open_paragraph("paste_picture", 0, &PARAGRAPH);
    let empty = word(&mut h, "Another") + vec2(60.0, 200.0);
    h.event(Event::PointerMoved(empty));
    h.step();
    paste_picture(&mut h);
    let (middle, width) = last_picture(&mut h, 0);
    assert!((middle - empty).length() < 1.0 && near(width, 150.0), "{middle:?} {empty:?} {width}");
    assert_eq!(app(&mut h).selected.as_ref().unwrap().sel, Selection::Picture(0));
    shot(&mut h, "47_paste_picture");
    app(&mut h).undo();
    assert!(scene(&mut h, 0).pictures.is_empty() && !dirty(&mut h), "one undo step");
    // Without the pointer on a page, in the middle of what is visible.
    h.event(Event::PointerMoved(Pos2::new(1100.0, 500.0)));
    h.step();
    paste_picture(&mut h);
    let page = scene(&mut h, 0).page;
    let seen = app(&mut h).page_rect(page).unwrap().intersect(app(&mut h).page_area());
    assert!((last_picture(&mut h, 0).0 - seen.center()).length() < 1.0);
}

#[test]
fn a_picture_is_pasted_on_the_page_in_view() {
    let mut h = open_pages("paste_page", 0, &vec![String::new(); 25], None);
    type_page(&mut h, "20", Key::Enter);
    settle(&mut h);
    h.event(Event::PointerMoved(Pos2::new(1100.0, 500.0)));
    h.step();
    paste_picture(&mut h);
    let with_pictures: Vec<_> = (0..25).filter(|p| !scene(&mut h, *p).pictures.is_empty()).collect();
    assert_eq!(with_pictures, [19]);
}

#[test]
fn a_picture_pasted_while_typing_keeps_the_text() {
    let mut h = open_paragraph("paste_typing", 0, &PARAGRAPH);
    cursor_before(&mut h, "few");
    type_slowly(&mut h, "very ");
    paste_picture(&mut h);
    assert!(trimmed(&mut h)[0].starts_with("This paragraph has a very few"), "{:#?}", trimmed(&mut h));
    assert_eq!(scene(&mut h, 0).pictures.len(), 1);
    app(&mut h).undo();
    assert!(scene(&mut h, 0).pictures.is_empty() && dirty(&mut h), "the text is a step of its own");
}

#[test]
fn the_menus_paste_pictures_where_they_were_opened() {
    let mut h = open_paragraph("paste_picture_menu", 0, &PARAGRAPH);
    app(&mut h).can_paste = || true;
    let empty = word(&mut h, "Another") + vec2(60.0, 200.0);
    let few = word(&mut h, "few") + vec2(100.0, 0.0);
    for at in [empty, few] {
        right_click(&mut h, at);
        copy_from_menu(&mut h, "Paste");
        paste_picture(&mut h);
        let (middle, _) = last_picture(&mut h, 0);
        // Near the top, the picture is moved so that all of it is on the page.
        assert!((middle.x - at.x).abs() < 1.0, "{middle:?} {at:?}");
        assert!(at != empty || (middle.y - at.y).abs() < 1.0, "{middle:?} {at:?}");
    }
    assert_eq!(scene(&mut h, 0).pictures.len(), 2);
}

#[test]
fn a_placeholder_next_to_a_picture_is_not_pasted_as_text() {
    let mut h = open_paragraph("placeholder", 0, &PARAGRAPH);
    let empty = word(&mut h, "Another") + vec2(60.0, 200.0);
    h.event(Event::PointerMoved(empty));
    h.step();
    h.event(Event::Paste("\u{FFFC}\n".into()));
    h.run_steps(4);
    assert!(!dirty(&mut h), "nothing without a picture");
    app(&mut h).clipboard_picture = || Some(clipboard_picture());
    h.event(Event::Paste("\u{FFFC}\n".into()));
    h.run_steps(4);
    assert_eq!(scene(&mut h, 0).pictures.len(), 1);
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3));
}

#[test]
fn a_picture_is_copied_with_everything_in_its_box() {
    let mut h = open_paragraph("copy_box", 0, &PARAGRAPH);
    let few = word(&mut h, "few");
    h.event(Event::PointerMoved(few));
    h.step();
    paste_picture(&mut h);
    // One half of it is see-through, with letters behind it.
    assert_eq!(copy(&mut h, false), None);
    let image = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyImage(image) => Some(image.clone()),
        _ => None,
    });
    let image = image.expect("nothing was copied");
    assert_eq!(image.resolution()[0], 625, "150 points, sharp enough to print them");
    assert!(image.pixels().iter().any(|p| p.r() > 200 && p.g() < 60), "the picture");
    assert!(image.pixels().iter().any(|p| p.r() < 60 && p.g() < 60 && p.b() < 60), "the letters");

    // In another file, it is as large as it was.
    open_second(&mut h, "chrome.pdf");
    h.event(Event::PasteImage(Arc::new(image)));
    settle(&mut h);
    shot(&mut h, "copied_box");
    let (_, width) = last_picture(&mut h, 0);
    assert!((width - 150.0).abs() < 0.5, "{width}");
    // The menu of a right-click has it, too.
    app(&mut h).undo();
    settle(&mut h);
    let (at, ..) = select_picture(&mut h);
    right_click(&mut h, at);
    assert!(h.query_by_label_contains("Copy").is_some());
}

// ---- line spacing --------------------------------------------------------

fn baselines(h: &mut Ui, texts: &[&str]) -> Vec<f64> {
    texts.iter().map(|t| extent(h, t).2).collect()
}

fn assert_near(is: &[f64], expected: &[f64]) {
    let same = is.len() == expected.len() && is.iter().zip(expected).all(|(a, b)| (a - b).abs() < 0.02);
    assert!(same, "{is:?}, expected {expected:?}");
}

fn click_button(h: &mut Ui, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(5);
}

#[test]
fn line_spacing_is_chosen_in_the_panel() {
    let texts = PARAGRAPH.map(|p| p.3);
    // Helvetica 12 pt, so 1.0 is 14.4 pt.
    for rotate in [0, 90] {
        let mut h = open_paragraph("spacing", rotate, &PARAGRAPH);
        let p = word(&mut h, "few");
        click(&mut h, p);
        assert!((app(&mut h).line_spacing().unwrap() - 15.0 / 14.4).abs() < 1e-6);
        click_button(&mut h, "1.5");
        shot(&mut h, &format!("50_spacing_{rotate}"));
        assert_near(&baselines(&mut h, &texts[..3]), &[700.0, 678.4, 656.8]);
        assert_eq!(trimmed(&mut h), texts);
        assert_eq!(selected_text(&mut h).len(), 3, "still selected");
        click_button(&mut h, "2.0");
        assert_near(&baselines(&mut h, &texts[..3]), &[700.0, 671.2, 642.4]);
        // It can be selected as a whole again, and gets smaller, too.
        keys(&mut h, Key::Escape, 1);
        let p = word(&mut h, "column");
        click(&mut h, p);
        assert_eq!(selected_text(&mut h).len(), 3);
        assert!((app(&mut h).line_spacing().unwrap() - 2.0).abs() < 1e-3);
        click_button(&mut h, "1.0");
        assert_near(&baselines(&mut h, &texts[..3]), &[700.0, 685.6, 671.2]);
        for _ in 0..3 {
            app(&mut h).undo();
        }
        assert_near(&baselines(&mut h, &texts), &[700.0, 685.0, 670.0, 600.0]);
        assert!(!dirty(&mut h));
    }
}

#[test]
fn line_spacing_moves_what_is_below() {
    let mut texts = PARAGRAPH;
    texts[3].1 = 640.0;
    let mut h = open_paragraph("spacing_room", 0, &texts);
    let p = word(&mut h, "few");
    click(&mut h, p);
    click_button(&mut h, "2.0");
    let below = extent(&mut h, "Another paragraph.").2;
    assert!(below < 642.4 - 20.0, "{below}");
    app(&mut h).undo();
    assert_near(&[extent(&mut h, "Another paragraph.").2], &[640.0]);
}

#[test]
fn a_paragraph_can_be_spread_over_two_pages() {
    let line = |i: usize| (72.0, 200.0 - 15.0 * i as f64, 12.0, PARAGRAPH[i % 2].3);
    let texts: Vec<_> = (0..9).map(line).collect();
    let mut h = open_paragraph("spacing_pages", 0, &texts);
    let p = word(&mut h, "few");
    click(&mut h, p);
    assert_eq!(selected_text(&mut h).len(), 9);
    click_button(&mut h, "2.0");
    assert_eq!(page_count(&mut h), 2);
    let (first, second) = (lines(&mut h, 0).len(), lines(&mut h, 1).len());
    assert!(first >= 4 && second >= 2 && first + second == 9, "{first} + {second}");
    assert_eq!(selected_text(&mut h).len(), first, "what is still on this page");
    assert_eq!(app(&mut h).message_text(), Some("Added a new page because the content no longer fit"));
    app(&mut h).undo();
    h.run_steps(3);
    assert_eq!((page_count(&mut h), lines(&mut h, 0).len()), (1, 9));
}

#[test]
fn line_spacing_is_only_for_several_lines() {
    let mut h = open_paragraph("spacing_none", 0, &PARAGRAPH);
    let p = word(&mut h, "Another");
    click(&mut h, p);
    h.run_steps(2);
    assert!(app(&mut h).selected.is_some() && h.query_by_label("Line spacing").is_none());
    // Lines that were just typed belong together.
    app(&mut h).granularity = Granularity::Line;
    click_button(&mut h, "Add");
    keys(&mut h, Key::Escape, 1);
    keys(&mut h, Key::Escape, 1);
    click_button(&mut h, "Add");
    click_button(&mut h, "Text");
    let at = app(&mut h).page_area().center();
    click(&mut h, at);
    type_slowly(&mut h, "One");
    new_line(&mut h);
    new_line(&mut h);
    type_slowly(&mut h, "Two");
    new_line(&mut h);
    type_slowly(&mut h, "Three");
    keys(&mut h, Key::Enter, 1);
    let words = ["One", "Two", "Three"];
    let before = baselines(&mut h, &words);
    assert!((app(&mut h).line_spacing().unwrap() - 1.0).abs() < 1e-3);
    click_button(&mut h, "1.5");
    let now = baselines(&mut h, &words);
    // The empty line grows as well.
    let expected: Vec<f64> = before.iter().map(|y| before[0] + 1.5 * (y - before[0])).collect();
    assert_near(&now, &expected);
}

#[test]
fn separate_lines_far_apart_are_no_paragraph() {
    let far = |third: &'static str| {
        [
            (72.0, 700.0, 12.0, "This is the first sentence, and it stands alone in its own long line."),
            (72.0, 671.0, 12.0, "Then comes the second sentence, which stands alone as well."),
            (72.0, 642.0, 12.0, third),
        ]
    };
    let mut h = open_paragraph("far", 0, &far("The end."));
    let p = word(&mut h, "first");
    click(&mut h, p);
    assert_eq!(selected_text(&mut h).len(), 1);
}

// ---- looks while typing --------------------------------------------------

/// Color of the first letter of a word on the first page.
fn color_of(h: &mut Ui, text: &str) -> [f32; 3] {
    let s = scene(h, 0);
    let find = |i| Some((i, s.text(i, 0..s.lines[i].units.len()).find(text)?));
    let (line, at) = (0..s.lines.len()).find_map(find).unwrap_or_else(|| panic!("{text} not found"));
    s.run_of(line, &(at..at + 1)).color.unwrap_or([0.0; 3])
}

const RED: [f32; 3] = [1.0, 0.0, 0.0];
const BLUE: [f32; 3] = [0.0, 0.0, 1.0];
const BLACK: [f32; 3] = [0.0; 3];

#[test]
fn a_double_click_marks_the_word() {
    for rotate in [0, 90] {
        let mut h = open_paragraph("mark", rotate, &PARAGRAPH);
        let p = word(&mut h, "column");
        double_click(&mut h, p);
        shot(&mut h, &format!("60_marked_{rotate}"));
        h.event(Event::Text("page".into()));
        h.run_steps(3);
        assert!(trimmed(&mut h)[1].starts_with("at the edge of a page by the"), "{:?}", trimmed(&mut h));
        // Again while typing, and a little beside the word.
        h.run_steps(20);
        let p = word(&mut h, "few") - if rotate == 0 { vec2(3.0, 0.0) } else { vec2(0.0, 2.0) };
        double_click(&mut h, p);
        h.event(Event::Text("lot of".into()));
        h.run_steps(3);
        assert!(trimmed(&mut h)[0].starts_with("This paragraph has a lot of lines"), "{:?}", trimmed(&mut h));
    }
}

#[test]
fn text_is_marked_with_a_shift_click_and_three_clicks() {
    let mut h = open_paragraph("mark_shift", 0, &PARAGRAPH);
    cursor_before(&mut h, "few");
    let to = word(&mut h, "lines") - vec2(3.0, 0.0);
    h.run_steps(20);
    click_with(&mut h, to, Modifiers::SHIFT);
    h.event(Event::Text("x ".into()));
    h.run_steps(3);
    assert!(trimmed(&mut h)[0].starts_with("This paragraph has a x lines of"), "{:?}", trimmed(&mut h));
    h.run_steps(20);
    let p = word(&mut h, "This");
    for _ in 0..3 {
        click(&mut h, p);
    }
    h.run_steps(2);
    h.event(Event::Text("New".into()));
    h.run_steps(3);
    assert_eq!(trimmed(&mut h), ["New", "Another paragraph."]);
}

#[test]
fn command_with_an_arrow_goes_to_the_ends_of_a_line() {
    let mut h = open_paragraph("command_arrows", 0, &PARAGRAPH);
    cursor_before(&mut h, "it ends");
    h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowRight);
    h.run_steps(2);
    type_slowly(&mut h, "!");
    h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    h.run_steps(2);
    type_slowly(&mut h, "x");
    assert_eq!(trimmed(&mut h)[2], "xfile, and it ends here.!");
}

#[test]
fn the_cursor_keeps_its_column_only_while_going_up_and_down() {
    let mut h = open_paragraph("goal", 0, &PARAGRAPH);
    cursor_before(&mut h, "by the program");
    // The last line is shorter, but the cursor finds its way back.
    keys(&mut h, Key::ArrowDown, 1);
    keys(&mut h, Key::ArrowUp, 1);
    type_slowly(&mut h, "#");
    assert!(trimmed(&mut h)[1].contains("#by the"), "{:?}", trimmed(&mut h));
    keys(&mut h, Key::ArrowUp, 1);
    keys(&mut h, Key::Home, 1);
    keys(&mut h, Key::ArrowDown, 1);
    type_slowly(&mut h, "#");
    assert!(trimmed(&mut h)[1].starts_with("#at the"), "{:?}", trimmed(&mut h));
}

#[test]
fn typing_brings_the_cursor_back_into_view() {
    let mut h = open_pages("follow_cursor", 0, &[wrapped(72.0, 700.0), wrapped(72.0, 700.0)], None);
    cursor_before(&mut h, "ends");
    wheel(&mut h, -500.0);
    let area = app(&mut h).page_area();
    let at = word(&mut h, "ends");
    assert!(!area.contains(at));
    type_slowly(&mut h, "x");
    h.run_steps(60);
    let at = word(&mut h, "xends");
    assert!(area.contains(at), "{at:?}");
}

#[test]
fn text_is_marked_across_two_pages() {
    let mut h = open_pages("mark_pages", 0, &[wrapped(72.0, 95.0), full_page(2)], None);
    scroll_to_end_of_first_page(&mut h);
    type_at_end(&mut h, "ends", LONGER);
    settle(&mut h);
    assert_eq!(page_count(&mut h), 3);
    let s = scene(&mut h, 1);
    let l = &s.lines[0];
    let end = l.frame.apply((l.units.last().unwrap().x1, 4.0));
    let end = app(&mut h).screen_pos(s.page, end).expect("the new page is visible");
    let from = word(&mut h, "ends") - vec2(3.0, 0.0);
    h.run_steps(20);
    drag(&mut h, from, &[from + vec2(20.0, 0.0), end]);
    type_slowly(&mut h, "#");
    settle(&mut h);
    let rest = lines(&mut h, 0);
    assert!(page_count(&mut h) == 2 && rest.iter().any(|l| l.trim_end().ends_with("it #")), "{rest:#?}");
}

#[test]
fn everything_can_be_changed_while_typing() {
    let mut h = open_paragraph("looks", 0, &PARAGRAPH);
    let p = word(&mut h, "few");
    click_twice(&mut h, p);
    for label in ["Rotation", "Position (pt)", "Font size (pt)", "Line spacing", "Color", "Font", "Delete"] {
        assert!(h.query_all_by_label(label).next().is_some(), "{label}");
    }
    app(&mut h).set_color(BLUE);
    h.run_steps(3);
    click_button(&mut h, "1.5");
    // Typing goes on where it was.
    type_slowly(&mut h, "x");
    assert_eq!(color_of(&mut h, "column"), BLUE);
    assert_eq!(color_of(&mut h, "Another"), BLACK);
    let heights: Vec<f64> = scene(&mut h, 0).lines.iter().map(|l| l.frame.f).collect();
    assert_near(&heights[..3], &[700.0, 678.4, 656.8]);
    shot(&mut h, "61_looks");
    keys(&mut h, Key::Enter, 1);
    assert_eq!(selected_text(&mut h).len(), 3);
    app(&mut h).undo();
    h.run_steps(3);
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3), "one undo step");
    assert_eq!(color_of(&mut h, "column"), BLACK);
    assert!(!dirty(&mut h));
}

#[test]
fn only_marked_words_get_the_color() {
    let mut h = open_paragraph("mark_color", 0, &PARAGRAPH);
    let p = word(&mut h, "column");
    double_click(&mut h, p);
    app(&mut h).set_color(RED);
    h.run_steps(3);
    let all = |h: &mut Ui| ["edge", "column", "by the"].map(|w| color_of(h, w));
    assert_eq!(all(&mut h), [BLACK, RED, BLACK]);
    shot(&mut h, "62_red_word");
    // The color stays with the word when there is more text in front of it.
    h.run_steps(20);
    let p = word(&mut h, "few");
    double_click(&mut h, p);
    type_slowly(&mut h, "surprisingly large number of");
    assert_eq!(all(&mut h), [BLACK, RED, BLACK]);
    assert_eq!(color_of(&mut h, "number"), BLACK);
    keys(&mut h, Key::Enter, 1);
    assert_eq!(all(&mut h), [BLACK, RED, BLACK]);
    // And when it is edited once more.
    h.run_steps(20);
    let p = word(&mut h, "column");
    double_click(&mut h, p);
    type_slowly(&mut h, "table");
    assert_eq!(["edge", "table", "by the"].map(|w| color_of(&mut h, w)), [BLACK, RED, BLACK]);
}

#[test]
fn numbers_in_the_panel_are_not_typed_on_the_page() {
    let mut h = open_paragraph("number", 0, &PARAGRAPH);
    let p = word(&mut h, "few");
    click_twice(&mut h, p);
    let size = h.get_by_value("12.0").rect().center();
    click(&mut h, size);
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    h.event(Event::Text("18".into()));
    h.run_steps(2);
    keys(&mut h, Key::Enter, 1);
    assert!(h.query_by_label("Editing text").is_some(), "Enter was for the number");
    let s = scene(&mut h, 0);
    assert!((s.lines[0].size - 18.0).abs() < 0.01, "{}", s.lines[0].size);
    assert!(!trimmed(&mut h).concat().contains("18"));
    // A click elsewhere completes the number as well, and ends typing.
    let size = h.get_by_value("18.0").rect().center();
    click(&mut h, size);
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    h.event(Event::Text("9".into()));
    h.run_steps(2);
    let away = app(&mut h).page_area().center() + vec2(0.0, 200.0);
    click(&mut h, away);
    h.run_steps(3);
    assert!(h.query_by_label("Editing text").is_none());
    let s = scene(&mut h, 0);
    assert!((s.lines[0].size - 9.0).abs() < 0.01, "{}", s.lines[0].size);
}

#[test]
fn turned_and_moved_text_can_be_typed_in() {
    let mut h = open_paragraph("turned", 0, &PARAGRAPH);
    let p = word(&mut h, "few");
    click_twice(&mut h, p);
    click_button(&mut h, "+90°");
    // The mouse finds the letters where they are now.
    h.run_steps(20);
    let p = word(&mut h, "column");
    double_click(&mut h, p);
    type_slowly(&mut h, "page");
    shot(&mut h, "63_turned");
    assert!(trimmed(&mut h).iter().any(|l| l.contains("edge of a page by")), "{:?}", trimmed(&mut h));
    keys(&mut h, Key::Enter, 1);
    assert_eq!(selected_text(&mut h).len(), 3);
    app(&mut h).undo();
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3));
}

#[test]
fn text_can_be_deleted_while_typing() {
    let mut h = open_paragraph("delete_typing", 0, &PARAGRAPH);
    let p = word(&mut h, "few");
    double_click(&mut h, p);
    type_slowly(&mut h, "many");
    // The other one deletes pages.
    let buttons: Vec<_> = h.query_all_by_label("Delete").map(|n| n.rect().center()).collect();
    let right = buttons.into_iter().max_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
    click(&mut h, right);
    h.run_steps(5);
    assert_eq!(trimmed(&mut h), ["Another paragraph."]);
    app(&mut h).undo();
    assert!(trimmed(&mut h)[0].starts_with("This paragraph has a many lines"));
}

#[test]
fn invisible_spaces_at_line_ends_are_not_shown() {
    let spaced = |(x, y, size, text): (f64, f64, f64, &'static str)| (x, y, size, &*format!("{text}  ").leak());
    let texts = PARAGRAPH.map(spaced);
    for (word_at, whole_line) in [("Another", true), ("few", false)] {
        let mut h = open_paragraph("spaces", 0, &texts);
        let p = word(&mut h, word_at);
        click_twice(&mut h, p);
        keys(&mut h, Key::End, 1);
        type_slowly(&mut h, "x");
        let now = trimmed(&mut h);
        assert!(now.concat().contains(if whole_line { "paragraph.x" } else { "wrappedx" }), "{now:?}");
        // A space that is typed is really there, and so is one that is deleted not.
        keys(&mut h, Key::Backspace, 1);
        type_slowly(&mut h, " y");
        let now = trimmed(&mut h).join(" ");
        assert!(now.contains(if whole_line { "paragraph. y" } else { "wrapped y at the" }), "{now}");
        assert!(!now.contains("  "), "{now}");
        keys(&mut h, Key::Backspace, 2);
        assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3));
        new_line(&mut h);
        type_slowly(&mut h, "z");
        assert!(lines(&mut h, 0).iter().any(|l| l.starts_with('z')), "{:?}", lines(&mut h, 0));
    }
    // Clicking behind the text puts the cursor right behind its last letter.
    let mut h = open_paragraph("spaces_click", 0, &texts);
    let p = word(&mut h, "Another");
    click_twice(&mut h, p);
    h.run_steps(20);
    let s = scene(&mut h, 0);
    let last = s.lines[3].units.iter().rfind(|u| !u.is_space()).unwrap();
    let end = app(&mut h).screen_pos(s.page, s.lines[3].frame.apply((last.x1 + 2.0, 4.0))).unwrap();
    click(&mut h, end);
    type_slowly(&mut h, "x");
    assert_eq!(trimmed(&mut h)[3], "Another paragraph.x");
    // Lines that grow together have one space between their words.
    let mut h = open_paragraph("spaces_join", 0, &texts);
    let p = word(&mut h, "few");
    double_click(&mut h, p);
    keys(&mut h, Key::Backspace, 1);
    keys(&mut h, Key::Delete, 1);
    for _ in 0..3 {
        h.key_press_modifiers(Modifiers::ALT, Key::Delete);
        h.run_steps(2);
    }
    // The spaces on both sides of the deleted words were real.
    keys(&mut h, Key::Delete, 1);
    let now = trimmed(&mut h).join(" ");
    assert!(!now.contains("  ") && now.contains("wrapped at the edge"), "{now}");
}

// ---- typed lines belong together -----------------------------------------

/// The text of the paragraph a click selects.
fn clicked(h: &mut Ui, text: &str) -> Vec<String> {
    app(h).selected = None;
    h.run_steps(20);
    let p = word(h, text);
    click(h, p);
    h.run_steps(2);
    selected_text(h).iter().map(|t| t.trim().to_string()).collect()
}

fn heights(h: &mut Ui) -> Vec<f64> {
    scene(h, 0).lines.iter().map(|l| (l.frame.f * 10.0).round() / 10.0).collect()
}

#[test]
fn typed_lines_belong_to_the_paragraph() {
    for rotate in [0, 90] {
        let mut h = open_paragraph("typed_lines", rotate, &PARAGRAPH);
        let p = word(&mut h, "few");
        click_twice(&mut h, p);
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        keys(&mut h, Key::ArrowRight, 1);
        for text in ["dddd", "ddd", "eee"] {
            new_line(&mut h);
            type_slowly(&mut h, text);
        }
        keys(&mut h, Key::Enter, 1);
        let all = ["This paragraph has a few lines of text that were wrapped", "at the edge of a column by the program that wrote the", "file, and it ends here.", "dddd", "ddd", "eee"];
        for text in ["few", "column", "dddd", "eee"] {
            assert_eq!(clicked(&mut h, text), all, "{text}");
        }
        assert_eq!(clicked(&mut h, "Another"), ["Another paragraph."]);
        // Also after it was saved and opened again.
        let bytes = app(&mut h).open.as_ref().unwrap().pdf.to_bytes().unwrap();
        let engine = rusticpdf::pdfium::Engine::start().unwrap();
        let pdf = rusticpdf::document::Pdf::open(&bytes, &engine).unwrap();
        let s = rusticpdf::scene::Scene::build(&pdf, pdf.pages()[0], &engine.std_widths);
        assert_eq!((0..s.lines.len()).map(|i| s.breaks(i)).collect::<Vec<_>>(), [0, 0, 0, 1, 1, 1, 0]);
        // And after a change of all of it.
        let before = heights(&mut h);
        clicked(&mut h, "ddd");
        app(&mut h).set_color(RED);
        h.run_steps(3);
        app(&mut h).finish_adjust();
        assert_eq!(clicked(&mut h, "few"), all);
        assert_eq!(heights(&mut h), before);
        click_button(&mut h, "1.5");
        assert_eq!(clicked(&mut h, "eee"), all);
        shot(&mut h, &format!("70_typed_lines_{rotate}"));
        // Text that gets longer still wraps in front of them.
        let p = word(&mut h, "few");
        click_twice(&mut h, p);
        type_slowly(&mut h, "surprisingly long and winding, but still quite a ");
        keys(&mut h, Key::Enter, 1);
        let now = clicked(&mut h, "few");
        assert_eq!(now[now.len() - 3..], ["dddd", "ddd", "eee"], "{now:?}");
        assert!(now.len() == 7 && now[3].ends_with("ends here."), "{now:?}");
    }
}

#[test]
fn typed_empty_lines_can_be_edited_again() {
    let mut h = open_paragraph("empty_lines", 0, &PARAGRAPH);
    let p = word(&mut h, "Another");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    new_line(&mut h);
    type_slowly(&mut h, "Two");
    new_line(&mut h);
    type_slowly(&mut h, "Three");
    keys(&mut h, Key::Enter, 1);
    let all = ["Another paragraph.", "Two", "Three"];
    assert_eq!(clicked(&mut h, "Three"), all);
    let y = heights(&mut h)[3..].to_vec();
    let step = y[1] - y[2];
    assert!((y[0] - y[1] - 2.0 * step).abs() < 0.11, "{y:?}");
    // Nothing moves only because it is edited.
    let p = word(&mut h, "Two");
    click_twice(&mut h, p);
    keys(&mut h, Key::Enter, 1);
    assert_eq!(heights(&mut h)[3..], y);
    // The cursor goes through the empty line, where something can be typed.
    h.run_steps(20);
    let p = word(&mut h, "Two");
    click_twice(&mut h, p);
    keys(&mut h, Key::ArrowUp, 1);
    type_slowly(&mut h, "One");
    assert_eq!(trimmed(&mut h)[3..], ["Another paragraph.", "One", "Two", "Three"]);
    assert_eq!(heights(&mut h)[3..], [y[0], y[0] - step, y[1], y[2]].map(|y| (y * 10.0).round() / 10.0));
    keys(&mut h, Key::Backspace, 3);
    assert_eq!(heights(&mut h)[3..], y);
    // Without the empty line, everything below moves up.
    keys(&mut h, Key::Backspace, 1);
    assert_eq!(trimmed(&mut h)[3..], all);
    assert_near(&heights(&mut h)[3..], &[y[0], y[0] - step, y[0] - 2.0 * step]);
    // One more, and the lines are one.
    keys(&mut h, Key::Delete, 1);
    assert_eq!(trimmed(&mut h)[3..], ["Another paragraph.Two", "Three"]);
    keys(&mut h, Key::Enter, 1);
    assert_eq!(clicked(&mut h, "Three"), ["Another paragraph.Two", "Three"]);
    // All text of a line in the middle can go.
    for _ in 0..4 {
        app(&mut h).undo();
    }
    h.run_steps(3);
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3));
}

#[test]
fn a_typed_line_can_lose_its_text() {
    let mut h = open_paragraph("lost_line", 0, &PARAGRAPH);
    let p = word(&mut h, "Another");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    for text in ["Two", "Three"] {
        new_line(&mut h);
        type_slowly(&mut h, text);
    }
    keys(&mut h, Key::Enter, 1);
    for text in ["Two", "Three"] {
        let y = heights(&mut h)[3..].to_vec();
        h.run_steps(20);
        let p = word(&mut h, text);
        click_twice(&mut h, p);
        h.run_steps(20);
        double_click(&mut h, p);
        keys(&mut h, Key::Backspace, 1);
        // What is typed there again gets the same place.
        type_slowly(&mut h, "New");
        assert_eq!(heights(&mut h)[3..], y, "{text}");
        keys(&mut h, Key::Backspace, 3);
        keys(&mut h, Key::Enter, 1);
        let left = if text == "Two" { &["Another paragraph.", "Three"][..] } else { &["Another paragraph."] };
        assert_eq!(clicked(&mut h, "Another"), left);
    }
}

/// A list with its bullets beside it. The second line from the end of the first
/// item ends early, although there was room for the next word.
const ITEMS: [(f64, f64, f64, &str); 8] = [
    (72.0, 700.0, 12.0, "-"),
    (90.0, 700.0, 12.0, "Propulsion was mostly supported by strong activity, driven"),
    (90.0, 686.0, 12.0, "by higher sales of parts and, to a lesser extent, by more"),
    (90.0, 672.0, 12.0, "deliveries, as well as higher services."),
    (90.0, 658.0, 12.0, "Turbines also contributed to the overall performance."),
    (72.0, 644.0, 12.0, "-"),
    (90.0, 644.0, 12.0, "Organic variations exclude changes in scope."),
    (90.0, 600.0, 12.0, "Something else"),
];

#[test]
fn a_line_that_ends_early_stays_in_its_paragraph() {
    let mut h = open_paragraph("early", 0, &ITEMS);
    let all: Vec<&str> = ITEMS[..7].iter().map(|i| i.3).collect();
    for text in ["strong", "Turbines", "Organic"] {
        assert_eq!(clicked(&mut h, text), all, "{text}");
    }
    assert_eq!(clicked(&mut h, "Something"), [ITEMS[7].3]);
    // Looking is not changing.
    let p = word(&mut h, "strong");
    click(&mut h, p);
    h.run_steps(20);
    click(&mut h, p);
    keys(&mut h, Key::Enter, 1);
    assert!(!dirty(&mut h));
    // The line break stays when the text above gets longer, even if it no longer
    // looks like one.
    let p = word(&mut h, "services.");
    click_twice(&mut h, p);
    h.run_steps(20);
    double_click(&mut h, p);
    type_slowly(&mut h, "services now");
    keys(&mut h, Key::Enter, 1);
    let now = clicked(&mut h, "Turbines");
    assert_eq!(now.len(), 7, "{now:?}");
    assert_eq!((&now[3][..], &now[4][..]), ("deliveries, as well as higher services now.", ITEMS[4].3));
    click_button(&mut h, "2.0");
    assert_eq!(clicked(&mut h, "Turbines"), now, "also with wide gaps");
}

#[test]
fn a_list_is_one_text() {
    let texts = [
        (72.0, 714.0, 12.0, "This includes:"),
        (72.0, 700.0, 12.0, "-  Financial expense of 123 million, of which 57 million of interests"),
        (84.0, 686.0, 12.0, "investments exceed the cost of debt and 188 million of loss, with"),
        (84.0, 672.0, 12.0, "provisions;"),
        (72.0, 658.0, 12.0, "-  Tax expense of 961 million, including the 322 million impact of a"),
        (84.0, 644.0, 12.0, "new corporate surtax."),
        (72.0, 627.0, 12.0, "The reconciliation of the income statement is something else."),
    ];
    let mut h = open_paragraph("items", 0, &texts);
    let of = |r: std::ops::Range<usize>| texts[r].iter().map(|t| t.3).collect::<Vec<_>>();
    // Together with the text that leads to it.
    for text in ["includes", "Financial", "exceed", "provisions", "Tax", "corporate"] {
        assert_eq!(clicked(&mut h, text), of(0..6), "{text}");
    }
    assert_eq!(clicked(&mut h, "reconciliation"), of(6..7));
    // A new line behind an item is an item, too.
    let p = word(&mut h, "corporate");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    type_slowly(&mut h, "Something new");
    keys(&mut h, Key::Enter, 1);
    let now = clicked(&mut h, "includes");
    assert_eq!(now[..6], of(0..6));
    assert_eq!(now[6..], ["- Something new"]);
}

/// Lines can begin with something like a bullet only because of where they were
/// wrapped.
#[test]
fn a_number_in_a_sentence_is_no_bullet() {
    let texts = [
        (72.0, 700.0, 12.0, "It took 87 days on average to answer an application \\(year before:"),
        (72.0, 686.0, 12.0, "64\\). This is what the regulation says that has been in force since the"),
        (72.0, 672.0, 12.0, "3. of May, and all of the other rules stay the same."),
    ];
    let mut h = open_paragraph("no_bullet", 0, &texts);
    let all = texts.map(|t| t.3.replace('\\', ""));
    for text in ["average", "regulation", "rules"] {
        assert_eq!(clicked(&mut h, text), all, "{text}");
    }
    // So a new line does not get one.
    let p = word(&mut h, "rules");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    type_slowly(&mut h, "New");
    assert_eq!(trimmed(&mut h)[3..], ["New"]);
}

/// Where the lines are: left edge and baseline.
fn spots(h: &mut Ui) -> Vec<(f64, f64)> {
    scene(h, 0).lines.iter().map(|l| (l.frame.e, l.frame.f)).collect()
}

fn assert_spots(now: &[(f64, f64)], expected: &[(f64, f64)]) {
    let is_near = |(a, b): (&(f64, f64), &(f64, f64))| (a.0 - b.0).abs() < 0.05 && (a.1 - b.1).abs() < 0.05;
    assert!(now.len() == expected.len() && now.iter().zip(expected).all(is_near), "{now:?} is not {expected:?}");
}

/// Where a text starts, along its line.
fn left_of(h: &mut Ui, text: &str) -> f64 {
    let s = scene(h, 0);
    let find = |(i, l): (usize, &rusticpdf::scene::Line)| {
        let all = s.text(i, 0..l.units.len());
        let at = all[..all.find(text)?].chars().count();
        Some(l.frame.apply((l.units[at].x0, 0.0)).0)
    };
    s.lines.iter().enumerate().find_map(find).unwrap_or_else(|| panic!("{text:?} is not there"))
}

/// Items with some space between them. The bullets are texts of their own.
const LOOSE: [(f64, f64, f64, &str); 9] = [
    (72.0, 740.0, 12.0, "This is what we expect:"),
    (72.0, 720.0, 12.0, "-"),
    (90.0, 720.0, 12.0, "The first item has two lines of text, so that everybody can see how"),
    (90.0, 706.0, 12.0, "wide it is."),
    (72.0, 686.0, 12.0, "-"),
    (90.0, 686.0, 12.0, "Second of them;"),
    (72.0, 666.0, 12.0, "-"),
    (90.0, 666.0, 12.0, "Last one"),
    (72.0, 600.0, 12.0, "Text far below"),
];

#[test]
fn items_of_a_list_wrap_on_their_own() {
    let mut h = open_paragraph("list_wraps", 0, &LOOSE);
    let before = spots(&mut h);
    let all: Vec<&str> = LOOSE[1..8].iter().map(|t| t.3).collect();
    for text in ["first", "wide", "Second", "Last"] {
        assert_eq!(clicked(&mut h, text), all, "{text}");
    }
    shot(&mut h, "71_list");
    // A longer item gets one more line. Those below keep their gaps.
    let p = word(&mut h, "Second");
    click_twice(&mut h, p);
    h.run_steps(20);
    double_click(&mut h, p);
    type_slowly(&mut h, "Another item that is now long enough to need a line more than before, the second");
    shot(&mut h, "72_list_typed");
    let now = spots(&mut h);
    let mut expected = before.clone();
    expected.insert(6, (90.0, 672.0));
    expected[7..9].iter_mut().for_each(|s| s.1 -= 14.0);
    assert_spots(&now[..9], &expected[..9]);
    assert_eq!(trimmed(&mut h)[7..9], ["-", "Last one"]);
    keys(&mut h, Key::Enter, 1);
    app(&mut h).undo();
    h.run_steps(3);
    assert_spots(&spots(&mut h), &before);
}

#[test]
fn a_list_can_get_lines_and_lose_items() {
    let mut h = open_paragraph("list_items", 0, &LOOSE);
    let p = word(&mut h, "Second");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    // Without the bullet it is only a new line.
    keys(&mut h, Key::Backspace, 1);
    type_slowly(&mut h, "more");
    // It starts where the text of the item does.
    assert_eq!(trimmed(&mut h)[5..9], ["Second of them;", "more", "-", "Last one"]);
    assert_spots(&spots(&mut h)[6..9], &[(90.0, 672.0), (72.0, 652.0), (90.0, 652.0)]);
    keys(&mut h, Key::Enter, 1);
    let all = clicked(&mut h, "more");
    assert_eq!(all.len(), 8);
    assert_eq!(clicked(&mut h, "Last"), all);
    // Also with other gaps.
    click_button(&mut h, "2.0");
    assert_eq!(clicked(&mut h, "first"), all);
    app(&mut h).undo();
    app(&mut h).undo();
    h.run_steps(3);

    // All of an item goes, with its bullet, the indent and the line break.
    let p = word(&mut h, "Second");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    keys(&mut h, Key::Backspace, "Second of them;".len() + 3);
    assert_eq!(trimmed(&mut h)[3..6], ["wide it is.", "-", "Last one"]);
    assert_spots(&spots(&mut h)[4..6], &[(72.0, 686.0), (90.0, 686.0)]);
    keys(&mut h, Key::Enter, 1);
    assert_eq!(clicked(&mut h, "Last").len(), 5);
}

/// How high the cursor and the frame around the edited text are on the screen.
fn cursor_and_frame(h: &mut Ui) -> (f32, f32) {
    // Every key press shows the cursor again.
    keys(h, Key::End, 1);
    let shapes = &h.output().shapes;
    let cursor = shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::LineSegment { points: [a, b], stroke } if stroke.width == 2.0 => Some(a.distance(*b)),
        _ => None,
    });
    let frame = shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Path(p) if p.closed && p.points.len() == 4 && p.stroke.width == 1.0 => Some(p.points[1].distance(p.points[2])),
        _ => None,
    });
    (cursor.expect("no cursor"), frame.expect("no frame"))
}

#[test]
fn a_bullet_does_not_make_the_cursor_and_the_frame_smaller() {
    // The same text without bullets, with some of the usual size, and with small ones.
    let sizes = [None, Some(12.0), Some(6.0)].map(|bullet| {
        let mut texts = vec![(90.0, 700.0, 12.0, "First of all"), (90.0, 686.0, 12.0, "and second")];
        if let Some(size) = bullet {
            texts.splice(0..0, [(72.0, 700.0, size, "*")]);
            texts.insert(2, (72.0, 686.0, size, "*"));
        }
        let mut h = open_paragraph("cursor_height", 0, &texts);
        let p = word(&mut h, "second");
        click_twice(&mut h, p);
        cursor_and_frame(&mut h)
    });
    assert!(sizes[0].0 > 10.0, "{sizes:?}");
    assert!(sizes.iter().all(|s| (s.0 - sizes[0].0).abs() < 0.1 && (s.1 - sizes[0].1).abs() < 0.1), "{sizes:?}");
}

#[test]
fn shift_enter_starts_a_new_item() {
    let mut h = open_paragraph("new_item", 0, &LOOSE);
    let p = word(&mut h, "Second");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    type_slowly(&mut h, "New one");
    // Bullet, text and gaps are like those of the other items.
    let expected = [(72.0, 686.0), (90.0, 686.0), (72.0, 666.0), (72.0, 646.0), (90.0, 646.0)];
    assert_eq!(trimmed(&mut h)[4..9], ["-", "Second of them;", "- New one", "-", "Last one"]);
    assert_spots(&spots(&mut h)[4..9], &expected);
    assert!((left_of(&mut h, "New") - 90.0).abs() < 0.05);
    keys(&mut h, Key::Enter, 1);
    let all = clicked(&mut h, "New");
    assert_eq!(all.len(), 8);
    assert_eq!(clicked(&mut h, "Last"), all);

    // The new item is one like the others.
    let p = word(&mut h, "New");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    type_slowly(&mut h, "Another");
    assert_eq!(trimmed(&mut h)[6..10], ["- New one", "- Another", "-", "Last one"]);
    assert_spots(&spots(&mut h)[7..10], &[(72.0, 646.0), (72.0, 626.0), (90.0, 626.0)]);
    assert!((left_of(&mut h, "Another") - 90.0).abs() < 0.05);
    keys(&mut h, Key::Enter, 1);
    app(&mut h).undo();
    app(&mut h).undo();
    h.run_steps(3);
    assert_eq!(spots(&mut h), LOOSE.map(|t| (t.0, t.1)));
}

#[test]
fn shift_enter_divides_an_item() {
    let mut h = open_paragraph("divided_item", 0, &LOOSE);
    cursor_before(&mut h, "everybody");
    new_line(&mut h);
    assert_eq!(trimmed(&mut h)[3..5], ["- everybody can see how wide it is.", "-"]);
    assert_spots(&spots(&mut h)[3..5], &[(72.0, 700.0), (72.0, 680.0)]);
    assert!((left_of(&mut h, "everybody") - 90.0).abs() < 0.05);
    // Without the bullet, the text goes out of the list first.
    keys(&mut h, Key::Backspace, 2);
    assert_eq!(trimmed(&mut h)[3..5], ["everybody can see how wide it is.", "-"]);
    assert!((left_of(&mut h, "everybody") - 72.0).abs() < 0.05);
    // Taking the line break away as well brings the old lines back.
    keys(&mut h, Key::Backspace, 1);
    type_slowly(&mut h, " ");
    assert_spots(&spots(&mut h), &LOOSE.map(|t| (t.0, t.1)));
}

#[test]
fn shift_enter_divides_an_item_where_it_was_wrapped() {
    let mut h = open_paragraph("divided_wrap", 0, &LOOSE);
    let p = word(&mut h, "first");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    type_slowly(&mut h, "This is ");
    assert_eq!(trimmed(&mut h)[2..6], [LOOSE[2].3, "-", "This is wide it is.", "-"]);
    assert_spots(&spots(&mut h)[2..6], &[(90.0, 720.0), (72.0, 700.0), (90.0, 700.0), (72.0, 680.0)]);
}

#[test]
fn new_items_keep_their_text_beside_the_number() {
    // The second line starts below the number.
    let texts = [
        (72.0, 720.0, 12.0, "(1) Remeasurement of foreign currency revenue at the rate that was"),
        (72.0, 706.0, 12.0, "effectively obtained."),
        (72.0, 692.0, 12.0, "(2) Changes in the fair value of instruments."),
        (72.0, 600.0, 12.0, "Text far below"),
    ];
    let mut h = open_paragraph("no_indent", 0, &texts);
    let left = left_of(&mut h, "Changes");
    let p = word(&mut h, "Changes");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    type_slowly(&mut h, "Cancellation");
    assert_eq!(trimmed(&mut h)[3], "(3) Cancellation");
    assert_spots(&spots(&mut h)[3..4], &[(72.0, 678.0)]);
    assert!((left_of(&mut h, "Cancellation") - left).abs() < 0.05);
}

#[test]
fn shift_enter_on_an_empty_item_ends_the_list() {
    let mut h = open_paragraph("empty_item", 0, &LOOSE);
    let p = word(&mut h, "Last");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    new_line(&mut h);
    type_slowly(&mut h, "plain");
    let now = trimmed(&mut h);
    assert_eq!(now.iter().filter(|t| *t == "-").count(), 3, "{now:?}");
    assert_eq!(now[8], "plain");
    assert_spots(&spots(&mut h)[8..9], &[(90.0, 652.0)]);
}

#[test]
fn backspace_leaves_a_list_in_steps() {
    let mut h = open_paragraph("leave_list", 0, &LOOSE);
    let p = word(&mut h, "Last");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    type_slowly(&mut h, "New");
    // The text and the bullet: still where the text of the items is.
    keys(&mut h, Key::Backspace, "New".len() + 1);
    type_slowly(&mut h, "in");
    assert_spots(&spots(&mut h)[7..9], &[(90.0, 666.0), (90.0, 652.0)]);
    keys(&mut h, Key::Backspace, "in".len());
    // Now outside of the list, at the same height.
    keys(&mut h, Key::Backspace, 1);
    type_slowly(&mut h, "Out of it");
    assert_eq!(trimmed(&mut h)[7..9], ["Last one", "Out of it"]);
    assert_spots(&spots(&mut h)[7..9], &[(90.0, 666.0), (72.0, 652.0)]);
    keys(&mut h, Key::Enter, 1);

    // It is still there when it is edited again, and gets no bullet.
    let before = spots(&mut h);
    h.run_steps(20);
    let p = word(&mut h, "Out");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    type_slowly(&mut h, "too");
    assert_eq!(trimmed(&mut h)[7..10], ["Last one", "Out of it", "too"]);
    assert_spots(&spots(&mut h)[..9], &before[..9]);
    assert_spots(&spots(&mut h)[9..10], &[(72.0, 638.0)]);
    // From there, Backspace goes to the line above.
    keys(&mut h, Key::Backspace, "too".len() + 1);
    type_slowly(&mut h, "!");
    assert_eq!(trimmed(&mut h)[8], "Out of it!");
}

#[test]
fn backspace_takes_a_line_with_text_out_of_a_list() {
    // The second line was only wrapped.
    let texts = [
        (72.0, 700.0, 12.0, "* Financial expense of 123 million, of which 57 million of interests"),
        (84.0, 686.0, 12.0, "investments exceed the cost of debt."),
        (72.0, 600.0, 12.0, "Text far below"),
    ];
    let before = texts.map(|t| (t.0, t.1));
    let mut h = open_paragraph("line_out_of_list", 0, &texts);
    cursor_before(&mut h, "investments");
    // What was just typed is deleted as usual, also the space in front.
    type_slowly(&mut h, "a");
    keys(&mut h, Key::Backspace, 2);
    type_slowly(&mut h, " ");
    assert_spots(&spots(&mut h), &before);
    // With the cursor put there, the line goes to the left, and then up.
    keys(&mut h, Key::Home, 1);
    keys(&mut h, Key::Backspace, 1);
    assert_spots(&spots(&mut h), &[before[0], (72.0, 686.0), before[2]]);
    keys(&mut h, Key::Backspace, 1);
    type_slowly(&mut h, " ");
    assert_spots(&spots(&mut h), &before);

    // An item whose bullet is a text of its own.
    let mut h = open_paragraph("item_out_of_list", 0, &LOOSE);
    cursor_before(&mut h, "Second");
    keys(&mut h, Key::Backspace, 1);
    assert_spots(&spots(&mut h)[4..6], &[(90.0, 686.0), (72.0, 666.0)]);
    keys(&mut h, Key::Backspace, 1);
    assert_eq!(trimmed(&mut h)[3..6], ["wide it is.", "Second of them;", "-"]);
    assert_spots(&spots(&mut h)[4..6], &[(72.0, 692.0), (72.0, 672.0)]);
}

#[test]
fn numbers_of_new_items_go_on() {
    let texts = [
        (72.0, 740.0, 12.0, "What to do:"),
        (72.0, 720.0, 12.0, "1."),
        (90.0, 720.0, 12.0, "Buy bread"),
        (72.0, 706.0, 12.0, "2."),
        (90.0, 706.0, 12.0, "Bake 3. cake"),
        (72.0, 692.0, 12.0, "3."),
        (90.0, 692.0, 12.0, "Eat all of it"),
        (72.0, 600.0, 12.0, "Text far below"),
    ];
    let mut h = open_paragraph("numbered", 0, &texts);
    let p = word(&mut h, "bread");
    click_twice(&mut h, p);
    keys(&mut h, Key::End, 1);
    new_line(&mut h);
    type_slowly(&mut h, "Buy milk");
    assert_eq!(trimmed(&mut h)[1..5], ["1. Buy bread", "2. Buy milk", "3. Bake 3. cake", "4. Eat all of it"]);
    assert_spots(&spots(&mut h)[1..5], &[(72.0, 720.0), (72.0, 706.0), (72.0, 692.0), (72.0, 678.0)]);
    for text in ["milk", "Bake", "Eat"] {
        let left = left_of(&mut h, if text == "milk" { "Buy milk" } else { text });
        assert!((left - 90.0).abs() < 0.05, "{text} is at {left}");
    }
}

#[test]
fn enter_starts_typing_in_the_selected_text() {
    let mut h = open_paragraph("enter_starts", 0, &LOOSE);
    clicked(&mut h, "Second");
    keys(&mut h, Key::Enter, 1);
    // The cursor is at the end, and the keys move it instead of the text.
    keys(&mut h, Key::ArrowUp, 1);
    keys(&mut h, Key::End, 1);
    type_slowly(&mut h, " and more");
    assert_eq!(trimmed(&mut h)[5], "Second of them; and more");
    keys(&mut h, Key::Enter, 1);
    assert_eq!(spots(&mut h), LOOSE.map(|t| (t.0, t.1)));
}

#[test]
fn a_heading_with_a_number_is_no_list() {
    let texts = [
        (72.0, 700.0, 12.0, "1. General."),
        (72.0, 686.0, 12.0, "A. The software and all other things that are part of it belong to"),
        (72.0, 672.0, 12.0, "somebody else."),
        (72.0, 630.0, 12.0, "2. Results"),
        (90.0, 616.0, 12.0, "a. better"),
        (90.0, 602.0, 12.0, "b. worse"),
        (72.0, 588.0, 12.0, "3. Outlook"),
    ];
    let mut h = open_paragraph("numbers", 0, &texts);
    assert_eq!(clicked(&mut h, "General."), ["1. General."]);
    assert_eq!(clicked(&mut h, "software").len(), 2);
    // Items may have items of their own.
    for text in ["Results", "better", "Outlook"] {
        assert_eq!(clicked(&mut h, text), ["2. Results", "a. better", "b. worse", "3. Outlook"], "{text}");
    }
}

#[test]
fn a_raised_sign_does_not_tear_a_paragraph_apart() {
    let texts = [
        (72.0, 700.0, 12.0, "Revenue was up by 19 percent compared to the first half of the year"),
        (72.0, 686.0, 12.0, "before. The change in scope was 560 million and the impact was"),
        (330.0, 691.0, 6.0, "1"),
        (72.0, 672.0, 12.0, "negative, with an average rate that is much higher than before."),
    ];
    let mut h = open_paragraph("raised", 0, &texts);
    assert_eq!(clicked(&mut h, "Revenue"), [texts[0].3, texts[1].3, texts[3].3]);
}

/// Some programs place every letter on its own and then jump to the end of the line.
#[test]
fn jumps_behind_letters_do_not_tear_a_paragraph_apart() {
    let mut h = open_texts("no_jumps", 0, &PARAGRAPH);
    let mut content = String::new();
    for l in &scene(&mut h, 0).lines {
        let end = l.units.last().unwrap().x1;
        for u in &l.units {
            let (x, y, size, jump) = (l.frame.e + u.x0, l.frame.f, l.size, (end - u.x1) / l.size * 1000.0);
            content += &format!("BT /F1 {size} Tf {x} {y} Td [({}) -{jump}] TJ ET\n", u.text);
        }
    }
    let mut h = open_page(content_page("jumps", 0, &content));
    app(&mut h).granularity = Granularity::Paragraph;
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3));
    assert_eq!(clicked(&mut h, "column"), PARAGRAPH[..3].iter().map(|p| p.3).collect::<Vec<_>>());
}

/// None of the lines is full, but they look the same and have equal gaps.
#[test]
fn short_lines_below_each_other_are_one_text() {
    let texts = [
        (72.0, 726.0, 14.0, "Attachments:"),
        (72.0, 700.0, 12.0, "Balance sheets"),
        (72.0, 686.0, 12.0, "Statements of income"),
        (72.0, 672.0, 12.0, "Statements of cash flow"),
        (72.0, 658.0, 12.0, "Revenue by areas of operation and by geographical regions"),
    ];
    let mut h = open_paragraph("short_lines", 0, &texts);
    let all: Vec<&str> = texts[1..].iter().map(|t| t.3).collect();
    for text in ["Balance", "income", "Revenue"] {
        assert_eq!(clicked(&mut h, text), all, "{text}");
    }
    assert_eq!(clicked(&mut h, "Attachments"), ["Attachments:"]);
    // Each one stays a line of its own when another one gets longer.
    type_at_end(&mut h, "Balance", " of the year");
    keys(&mut h, Key::Enter, 1);
    let now = clicked(&mut h, "income");
    assert_eq!(now[0], "Balance sheets of the year");
    assert_eq!(now[1..], all[1..]);
}

#[test]
fn an_indented_line_above_does_not_tear_a_paragraph_apart() {
    let texts = [
        (108.0, 714.0, 12.0, "please register to receive the login details by using this link:"),
        (108.0, 700.0, 12.0, "https://register.example.com/register/7010d20cccf4979b62c087911"),
        (72.0, 686.0, 12.0, "Registration links are also available on the website under Finance as well as"),
        (72.0, 672.0, 12.0, "in the sections for results."),
    ];
    let mut h = open_paragraph("indented", 0, &texts);
    let below: Vec<&str> = texts[2..].iter().map(|t| t.3).collect();
    for text in ["Registration", "sections"] {
        assert_eq!(clicked(&mut h, text), below, "{text}");
    }
}

#[test]
fn rows_of_a_table_are_no_paragraph() {
    let texts = [
        (72.0, 700.0, 12.0, "Impairment reversal and other infrequent items"),
        (400.0, 700.0, 12.0, "12"),
        (72.0, 686.0, 12.0, "Goodwill of all the companies in the group that"),
        (400.0, 686.0, 12.0, "34"),
        (72.0, 672.0, 12.0, "were bought."),
        (400.0, 672.0, 12.0, "56"),
        (72.0, 658.0, 12.0, "Provisions"),
        (400.0, 658.0, 12.0, "78"),
    ];
    let mut h = open_paragraph("rows", 0, &texts);
    assert_eq!(clicked(&mut h, "Provisions"), ["Provisions"]);
    // Nor is a title part of the text below.
    let mut texts = PARAGRAPH;
    texts[3] = (72.0, 715.0, 12.0, "A title");
    let mut h = open_paragraph("title", 0, &texts);
    assert_eq!(clicked(&mut h, "title"), ["A title"]);
    assert_eq!(clicked(&mut h, "column").len(), 3);
}

#[test]
fn every_row_of_a_table_is_a_text_of_its_own() {
    // Both rows end at the same edge, like lines that are full.
    let rows = "BT /F1 12 Tf 15 TL 72 700 Td [(Sales)-18000(21)-3000(34)] TJ T* [(Costs)-17945(56)-3000(78)] TJ ET";
    for granularity in [Granularity::Paragraph, Granularity::Line] {
        let mut h = open_page(content_page("own_rows", 0, rows));
        app(&mut h).granularity = granularity;
        assert_eq!(clicked(&mut h, "Sales"), ["Sales 21 34"]);
        assert_eq!(clicked(&mut h, "Costs"), ["Costs 56 78"]);
        let places = |h: &mut Ui| ["21", "34", "Costs", "56", "78"].map(|text| word(h, text));
        let before = places(&mut h);
        h.run_steps(20);
        let p = word(&mut h, "Sales");
        double_click(&mut h, p);
        type_slowly(&mut h, "Sales of the last year");
        let now = places(&mut h);
        assert!(before.iter().zip(now).all(|(a, b)| (*a - b).length() < 0.1), "{granularity:?} {before:?} {now:?}");
        // The frame ends behind the last number.
        let end = extent(&mut h, "Sales of the last year 21 34").1;
        let by = frame_corners(&mut h)[1].x - on_page(&mut h, 0, end, 0.0).x;
        assert!((5.0..16.0).contains(&by), "{granularity:?}: {by}");
    }
}

#[test]
fn long_text_in_a_cell_goes_on_below_itself() {
    let rows = "BT /F1 12 Tf 15 TL 72 700 Td [(Sales)-18000(21)-3000(34)] TJ T* [(Costs)-17945(56)-3000(78)] TJ ET";
    let long_word = format!("Sales{}", "s".repeat(50));
    for (i, typed) in [&long_word[..], "Sales of all the shops in the north and in the south"].into_iter().enumerate() {
        let mut h = open_page(content_page("long_cell", 0, rows));
        let places = |h: &mut Ui| ["21", "34"].map(|text| word(h, text));
        let before = places(&mut h);
        let p = word(&mut h, "Sales");
        double_click(&mut h, p);
        type_slowly(&mut h, typed);
        shot(&mut h, &format!("41_long_cell_{i}"));
        let now = places(&mut h);
        assert!(before.iter().zip(now).all(|(a, b)| (*a - b).length() < 0.1), "{typed}: {before:?} {now:?}");
        // Both lines end in front of the next column, and the next row has moved down.
        let all = lines(&mut h, 0);
        let cell: Vec<&String> = all.iter().filter(|l| !l.contains("21") && !l.contains("Costs")).collect();
        assert_eq!(cell.len(), 2, "{all:#?}");
        for (line, wanted) in cell.iter().zip([700.0, 685.0]) {
            let (left, right, y) = extent(&mut h, line.trim());
            assert!(near(left, 72.0) && right < 318.0 && near(y, wanted), "{line}: {left} {right} {y}");
        }
        assert!(near(height(&mut h, 0, "Costs"), 670.0), "{typed}: {}", height(&mut h, 0, "Costs"));
        if i == 0 {
            // Both lines are still the same word, also after typing has ended.
            keys(&mut h, Key::Enter, 1);
            app(&mut h).granularity = Granularity::Paragraph;
            assert_eq!(clicked(&mut h, "Sales").concat(), typed);
        }
    }
    // In the last column, not even a number leaves the page.
    let mut h = open_page(content_page("long_number", 0, rows));
    let p = word(&mut h, "34");
    double_click(&mut h, p);
    type_slowly(&mut h, &"34".repeat(25));
    assert!(scene(&mut h, 0).lines.iter().all(|l| l.quad()[1].0 < 560.0), "{:#?}", lines(&mut h, 0));
}

#[test]
fn an_address_stays_one_text() {
    let mut h = open_paragraph("address", 0, &PARAGRAPH);
    click_button(&mut h, "Add");
    click_button(&mut h, "Text");
    let at = app(&mut h).page_area().center();
    click(&mut h, at);
    for (i, text) in ["Jane Doe", "Long Street 1", "12345 Town"].into_iter().enumerate() {
        if i > 0 {
            new_line(&mut h);
        }
        type_slowly(&mut h, text);
    }
    keys(&mut h, Key::Enter, 1);
    assert_eq!(clicked(&mut h, "Street"), ["Jane Doe", "Long Street 1", "12345 Town"]);
    assert!(h.query_by_label("Line spacing").is_some());
}

// ---- making room ---------------------------------------------------------

/// A file with these page contents. Fonts: F1; pictures: Im. A link is on the
/// first page at `link`.
fn open_pages<'a>(name: &str, rotate: i32, contents: &[String], link: Option<[i32; 4]>) -> Ui<'a> {
    use lopdf::{Document, Object, Stream, dictionary};
    let mut doc = Document::with_version("1.7");
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let picture = dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 1, "BitsPerComponent" => 8,
        "ColorSpace" => "DeviceRGB",
    };
    let picture = doc.add_object(Stream::new(picture, vec![200, 60, 60, 60, 60, 200]));
    let tree = doc.new_object_id();
    let mut kids: Vec<Object> = vec![];
    for (i, content) in contents.iter().enumerate() {
        let content = doc.add_object(Stream::new(Default::default(), content.clone().into_bytes()));
        let mut page = dictionary! {
            "Type" => "Page", "Parent" => tree, "Contents" => content, "Rotate" => rotate,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => font }, "XObject" => dictionary! { "Im" => picture },
            },
        };
        if let Some(rect) = link.filter(|_| i == 0) {
            let link = doc.add_object(dictionary! {
                "Type" => "Annot", "Subtype" => "Link", "Rect" => rect.map(Object::from).to_vec(),
                "A" => dictionary! { "S" => "URI", "URI" => Object::string_literal("https://example.com") },
            });
            page.set("Annots", vec![link.into()]);
        }
        kids.push(doc.add_object(page).into());
    }
    doc.objects.insert(tree, dictionary! { "Type" => "Pages", "Count" => kids.len() as i64, "Kids" => kids }.into());
    let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    doc.trailer.set("Root", root);
    let path = std::env::temp_dir().join(format!("rusticpdf-{name}-{}.pdf", std::process::id()));
    doc.save(&path).unwrap();
    let mut h = start(None);
    app(&mut h).open_path(&path);
    std::fs::remove_file(path).unwrap();
    app(&mut h).granularity = Granularity::Paragraph;
    settle(&mut h);
    h
}

fn text(x: f64, y: f64, text: &str) -> String {
    format!("BT /F1 12 Tf {x} {y} Td ({text}) Tj ET\n")
}

/// Baseline of the first line that begins with this text on a page.
fn height(h: &mut Ui, page: usize, start: &str) -> f64 {
    let s = scene(h, page);
    let at = (0..s.lines.len()).find(|i| s.text(*i, 0..s.lines[*i].units.len()).starts_with(start));
    s.lines[at.unwrap_or_else(|| panic!("{start:?} not in {:#?}", lines(h, page)))].frame.f
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.02
}

const WRAPPED: [&str; 3] = [
    "This paragraph has a few lines of text that were wrapped",
    "at the edge of a column by the program that wrote the",
    "file, and it ends here.",
];

fn wrapped(x: f64, y: f64) -> String {
    WRAPPED.iter().enumerate().map(|(i, t)| text(x, y - 15.0 * i as f64, t)).collect()
}

/// Longer than one line, so that a line is added.
const LONGER: &str = " It goes on and on, because there is a lot to say about it";

#[test]
fn what_is_below_moves_down_until_a_gap_is_large_enough() {
    for rotate in [0, 90] {
        let page = wrapped(72.0, 700.0)
            + "0.8 0.9 1 rg 70 560 300 60 re f 0 g\n"
            + &text(80.0, 600.0, "In a box")
            + "72 540 m 340 540 l S\n"
            + "q 100 0 0 50 72 470 cm /Im Do Q\n"
            + &text(72.0, 200.0, "Signature");
        let mut h = open_pages("push", rotate, &[page], Some([78, 595, 130, 615]));
        // Lower edge of the text 667.4, box from 620: more than two lines, which
        // are used up first.
        type_at_end(&mut h, "ends", LONGER);
        assert!(near(height(&mut h, 0, "In a box"), 600.0));
        type_slowly(&mut h, LONGER);
        type_slowly(&mut h, LONGER);
        shot(&mut h, &format!("40_push_{rotate}"));
        let down = 600.0 - height(&mut h, 0, "In a box");
        assert!((10.0..45.0).contains(&down), "{down}");
        let s = scene(&mut h, 0);
        let tops: Vec<f64> = s.drawings.iter().map(|d| d.area.y1).collect();
        assert!(near(tops[0], 620.25 - down) && near(tops[1], 540.25 - down), "{tops:?}");
        assert!(near(s.pictures[0].matrix.f, 470.0 - down));
        assert!(near(height(&mut h, 0, "Signature"), 200.0), "enough space above it");
        let link = |h: &mut Ui| {
            let pdf = &app(h).open.as_ref().unwrap().pdf;
            let list = pdf.page_dict(pdf.pages()[0]).get(b"Annots").unwrap().as_array().unwrap();
            let link = pdf.doc.get_dictionary(list[0].as_reference().unwrap()).unwrap();
            f64::from(link.get(b"Rect").unwrap().as_array().unwrap()[1].as_float().unwrap())
        };
        assert!(near(link(&mut h), 595.0 - down));
        // Everything comes back when the text gets shorter again.
        keys(&mut h, Key::Backspace, 3 * LONGER.len());
        assert!(near(height(&mut h, 0, "In a box"), 600.0) && near(link(&mut h), 595.0));
        type_slowly(&mut h, &LONGER.repeat(3));
        keys(&mut h, Key::Enter, 1);
        assert!(!near(height(&mut h, 0, "In a box"), 600.0));
        app(&mut h).undo();
        assert!(near(height(&mut h, 0, "In a box"), 600.0) && !dirty(&mut h), "one undo step");
    }
}

#[test]
fn nothing_moves_if_that_is_turned_off() {
    let path = std::env::temp_dir().join(format!("rusticpdf-room-{}/settings.txt", std::process::id()));
    let page = wrapped(72.0, 700.0) + &wrapped(72.0, 640.0);
    let mut h = open_pages("off", 0, &[page], None);
    type_at_end(&mut h, "ends", LONGER);
    assert!(near(height(&mut h, 0, "at the edge of a column"), 685.0));
    let second = |h: &mut Ui| {
        let s = scene(h, 0);
        let is = |i: &usize| s.text(*i, 0..s.lines[*i].units.len()).starts_with("This paragraph");
        (0..s.lines.len()).filter(is).map(|i| s.lines[i].frame.f).fold(f64::MAX, f64::min)
    };
    assert!(near(second(&mut h), 625.0));
    // The choice has an effect at once.
    h.get_by_label("Move what is below down").click();
    settle(&mut h);
    assert!(near(second(&mut h), 640.0));
    h.get_by_label("Move what is below down").click();
    settle(&mut h);
    assert!(near(second(&mut h), 625.0));

    // It is remembered, like how much text a click selects.
    let mut settings = Settings::load_from(path.clone());
    assert!(settings.make_room && settings.search_opens_panel && settings.granularity == Granularity::Paragraph);
    (settings.make_room, settings.search_opens_panel, settings.granularity) = (false, false, Granularity::Word);
    settings.save();
    let settings = Settings::load_from(path.clone());
    assert!(!settings.make_room && !settings.search_opens_panel);
    assert!(settings.granularity == Granularity::Word && settings.panel_open);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn the_other_column_stays() {
    let left = wrapped(40.0, 700.0) + &wrapped(40.0, 640.0) + &wrapped(40.0, 580.0);
    let small = |s: String| s.replace("/F1 12", "/F1 8");
    let right: String = [700.0, 640.0, 580.0].map(|y| wrapped(320.0, y)).concat();
    let mut h = open_pages("columns", 0, &[small(left + &right)], None);
    let p = word(&mut h, "ends");
    double_click(&mut h, p);
    keys(&mut h, Key::End, 1);
    type_slowly(&mut h, LONGER);
    shot(&mut h, "41_columns");
    let s = scene(&mut h, 0);
    let mut starts: Vec<(i64, i64)> = (0..s.lines.len())
        .filter(|i| s.text(*i, 0..s.lines[*i].units.len()).starts_with("This paragraph"))
        .map(|i| (s.lines[i].frame.e.round() as i64, s.lines[i].frame.f.round() as i64))
        .collect();
    starts.sort();
    assert_eq!(starts[3..], [(320, 580), (320, 640), (320, 700)]);
    assert!(starts[0].1 < 580 && starts[1].1 < 640 && starts[2] == (40, 700), "{starts:?}");
}

#[test]
fn table_rows_stay_together() {
    let mut page = String::new();
    for (i, y) in [700.0, 660.0, 620.0].into_iter().enumerate() {
        page += &text(80.0, y, &format!("Cell {i}"));
        page += &text(200.0, y, &format!("Price {i}"));
        page += &format!("70 {} m 400 {} l S\n", y - 8.0, y - 8.0);
    }
    let mut h = open_pages("table", 0, &[page], None);
    app(&mut h).granularity = Granularity::Line;
    type_at_end(&mut h, "Cell 0", " with quite a lot of text that needs several lines");
    shot(&mut h, "42_table");
    let first = lines(&mut h, 0).into_iter().find(|l| l.contains("Price 0")).unwrap();
    assert!(near(height(&mut h, 0, &first), 700.0));
    for i in [1, 2] {
        let (cell, price) = (height(&mut h, 0, &format!("Cell {i}")), height(&mut h, 0, &format!("Price {i}")));
        assert!(near(cell, price) && cell < 700.0 - 40.0 * i as f64 - 5.0, "{cell} {price}");
    }
}

/// Paragraphs from the top to the bottom, and a footer.
fn full_page(number: usize) -> String {
    let paragraphs: String = (0..12).map(|i| wrapped(72.0, 760.0 - 60.0 * i as f64)).collect();
    paragraphs + "72 50 m 500 50 l S\n" + &text(72.0, 36.0, &format!("Report, page {number}"))
}

#[test]
fn what_does_not_fit_goes_to_a_new_page() {
    let mut h = open_pages("overflow", 0, &[full_page(1), full_page(2)], None);
    let old = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    let all = lines(&mut h, 0).len();
    let second = lines(&mut h, 1);
    type_at_end(&mut h, "ends", LONGER);
    shot(&mut h, "43_overflow");
    assert_eq!(app(&mut h).message_text(), Some("Added a new page because the content no longer fit"));
    assert_eq!(page_count(&mut h), 3);
    assert_eq!(lines(&mut h, 2), second, "the page after it is not affected");
    let moved = lines(&mut h, 1);
    assert!(!moved.is_empty() && lines(&mut h, 0).len() + moved.len() == all + 1, "{moved:#?}");
    assert!(near(height(&mut h, 0, "Report"), 36.0), "the footer stays");
    assert!(height(&mut h, 1, moved[0].trim()) > 750.0);
    // Shorter again: the page disappears.
    keys(&mut h, Key::Backspace, LONGER.len());
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), old);
    type_slowly(&mut h, LONGER);
    keys(&mut h, Key::Enter, 1);
    settle(&mut h);
    assert_eq!(page_count(&mut h), 3);
    // More text goes to the same page, above what is already there.
    type_at_end(&mut h, "say", LONGER);
    keys(&mut h, Key::Enter, 1);
    settle(&mut h);
    shot(&mut h, "44_overflow_again");
    assert_eq!(page_count(&mut h), 3);
    let now = lines(&mut h, 1);
    assert_eq!(now.len(), moved.len() + 1, "{now:#?}");
    assert!(near(height(&mut h, 1, now[0].trim()) - height(&mut h, 1, now[1].trim()), 15.0), "{now:#?}");
    // The file is fine and still knows about the page.
    let bytes = app(&mut h).open.as_ref().unwrap().pdf.to_bytes().unwrap();
    let saved = Pdf::open(&bytes, &ENGINE).unwrap();
    assert_eq!(saved.pages().len(), 3);
    assert!(saved.continuation(saved.pages()[0]).is_some_and(|(p, _)| p == saved.pages()[1]));
    let s = Scene::build(&saved, saved.pages()[1], &ENGINE.std_widths);
    assert_eq!(s.lines.len(), now.len());
    app(&mut h).undo();
    app(&mut h).undo();
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), old);
    assert!(!dirty(&mut h) && lines(&mut h, 1) == second);
}

#[test]
fn typing_goes_on_on_the_next_page() {
    let mut h = open_pages("typing", 0, &[wrapped(72.0, 95.0), full_page(2)], None);
    let page = |h: &mut Ui, i: usize| app(h).open.as_ref().unwrap().pdf.pages()[i];
    scroll_to_end_of_first_page(&mut h);
    type_at_end(&mut h, "ends", LONGER);
    settle(&mut h);
    shot(&mut h, "45_next_page");
    assert_eq!(page_count(&mut h), 3);
    assert_eq!(lines(&mut h, 1).len(), 1, "{:#?}", lines(&mut h, 1));
    // A click puts the cursor into the text on the new page.
    let id = page(&mut h, 1);
    let s = scene(&mut h, 1);
    let at = s.lines[0].frame.apply((s.lines[0].units[0].x0 + 0.5, 4.0));
    let at = app(&mut h).screen_pos(id, at).expect("the new page is visible");
    click(&mut h, at);
    type_slowly(&mut h, "Here ");
    assert!(lines(&mut h, 1)[0].starts_with("Here "), "{:#?}", lines(&mut h, 1));
    // So much that several pages are needed.
    h.event(Event::Text(LONGER.repeat(130)));
    settle(&mut h);
    shot(&mut h, "46_many_pages");
    assert!(page_count(&mut h) > 4);
    for i in 1..page_count(&mut h) - 1 {
        let s = scene(&mut h, i);
        assert!(!s.lines.is_empty() && s.lines.iter().all(|l| l.frame.f > 55.0 && l.frame.f < 800.0), "page {i}");
    }
    keys(&mut h, Key::Escape, 1);
    assert!(page_count(&mut h) == 2 && !dirty(&mut h));
}

fn scroll_to_end_of_first_page(h: &mut Ui) {
    for _ in 0..30 {
        let page = app(h).open.as_ref().unwrap().pdf.pages()[0];
        let bottom = app(h).page_rect(page).map_or(0.0, |r| r.bottom());
        if bottom < 700.0 {
            break;
        }
        wheel(h, -100.0);
    }
    settle(h);
}

/// An app that finds the given answer instead of asking GitHub.
fn with_updates<'a>(settings: impl Fn() -> Settings + 'a, latest: fn(&str) -> anyhow::Result<Option<Version>>) -> Ui<'a> {
    let mut h = start_with(None, settings);
    app(&mut h).updates.source = Source { repository: "https://github.com/a/b", latest };
    h.run_steps(2);
    h
}

#[test]
fn a_newer_version_is_offered_for_download() {
    let mut h = with_updates(Settings::default, |_| Ok(Some([999, 0, 0])));
    shot(&mut h, "update-search");
    h.get_by_label("Check for updates").click();
    settle(&mut h);
    shot(&mut h, "update-found");
    assert!(h.query_by_label("Version 999.0.0 is available.").is_some());
    h.get_by_label("Download").click();
    h.step();
    let opened = h.output().platform_output.commands.iter().any(
        |c| matches!(c, egui::OutputCommand::OpenUrl(o) if o.url == "https://github.com/a/b/releases/latest"),
    );
    assert!(opened);
    h.get_by_label("Later").click();
    h.run_steps(2);
    assert!(h.query_by_label("Version 999.0.0 is available.").is_none());
}

thread_local! {
    /// The files the app was started again with, each time.
    static RESTARTED: std::cell::RefCell<Vec<Vec<PathBuf>>> = const { std::cell::RefCell::new(vec![]) };
}

/// As on a Mac, where a click installs the new version.
fn with_installer<'a>(file: Option<&str>, install: fn(Version) -> anyhow::Result<()>) -> Ui<'a> {
    let restart = |files: &[PathBuf]| {
        RESTARTED.with_borrow_mut(|r| r.push(files.to_vec()));
        Ok(())
    };
    let mut h = start(file);
    let updates = &mut app(&mut h).updates;
    updates.source = Source { repository: "https://github.com/a/b", latest: |_| Ok(Some([999, 0, 0])) };
    updates.installer = Some(Installer { install, restart, command: "brew upgrade rusticpdf" });
    app(&mut h).look_for_updates_daily();
    settle(&mut h);
    h
}

#[test]
fn a_click_installs_a_newer_version_and_another_one_starts_it() {
    let mut h = with_installer(Some("chrome.pdf"), |version| {
        assert_eq!(version, [999, 0, 0]);
        std::thread::sleep(std::time::Duration::from_millis(100));
        Ok(())
    });
    shot(&mut h, "update-install");
    h.get_by_label("Update").click();
    h.run_steps(3);
    assert!(h.query_by_label("Installing version 999.0.0…").is_some());
    assert!(h.query_by_label("Update").is_none(), "not twice at the same time");
    settle(&mut h);
    shot(&mut h, "update-installed");
    // Changes are not lost.
    select_picture(&mut h);
    keys(&mut h, Key::Delete, 1);
    h.get_by_label("Restart").click();
    h.run_steps(3);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(RESTARTED.take().is_empty());
    h.get_by_label("Restart").click();
    h.run_steps(3);
    h.get_by_label("Don't save").click();
    h.run_steps(3);
    assert_eq!(RESTARTED.take(), [vec![fixture("chrome.pdf")]]);
}

#[test]
fn files_from_the_finder_do_not_replace_the_open_one() {
    let mut h = start(None);
    let files = app(&mut h).connect_files();
    let (first, second) = (fixture("chrome.pdf"), fixture("forms_and_clips.pdf"));
    let both = vec![first.clone(), second.clone()];
    files.send(first.clone()).unwrap();
    files.send(second.clone()).unwrap();
    settle(&mut h);
    assert_eq!(tabs(&mut h), (both.clone(), second.clone()));
    // One that is open already only comes into view.
    files.send(first.clone()).unwrap();
    settle(&mut h);
    assert_eq!(tabs(&mut h), (both.clone(), first.clone()));
    // A question about the file in view has to be answered first.
    select_picture(&mut h);
    app(&mut h).delete_selected();
    h.key_press_modifiers(Modifiers::COMMAND, Key::W);
    h.run_steps(3);
    files.send(second.clone()).unwrap();
    h.run_steps(3);
    assert_eq!(tabs(&mut h).1, first);
    h.get_by_label("Cancel").click();
    settle(&mut h);
    assert_eq!(tabs(&mut h), (both, second));
}

#[test]
fn an_installation_is_not_called_a_search() {
    let mut h = with_installer(None, |_| {
        std::thread::sleep(std::time::Duration::from_millis(500));
        Ok(())
    });
    let (send, _) = app(&mut h).connect_menu();
    send.send(Command::About).unwrap();
    settle(&mut h);
    h.get_by_label("Update now").click();
    h.run_steps(3);
    // Searching has to wait for it.
    send.send(Command::CheckForUpdates).unwrap();
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("Installing version 999.0.0…").count(), 2, "in the bar and in the window");
    assert!(h.query_all_by_label_contains("Checking").next().is_none());
    settle(&mut h);
    assert!(h.query_by_label("Restart now").is_some());
}

#[test]
fn the_command_for_the_terminal_is_offered_if_the_installation_fails() {
    let mut h = with_installer(None, |_| Err(anyhow::anyhow!("no internet")));
    let (send, _) = app(&mut h).connect_menu();
    send.send(Command::About).unwrap();
    settle(&mut h);
    shot(&mut h, "about-install");
    h.get_by_label("Update now").click();
    settle(&mut h);
    shot(&mut h, "about-install-failed");
    assert!(h.query_by_label("Could not install it: no internet").is_some());
    h.get_by_label("Copy command for the Terminal").click();
    h.step();
    let commands = &h.output().platform_output.commands;
    assert!(commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == "brew upgrade rusticpdf")));
    h.get_by_label("Close").click();
    h.run_steps(3);
    shot(&mut h, "update-failed");
    assert!(h.query_by_label("Copy command").is_some());
    // Searching again allows another try.
    send.send(Command::CheckForUpdates).unwrap();
    settle(&mut h);
    assert!(h.query_by_label("Update").is_some());
}

fn opened(h: &Ui, url: &str) -> bool {
    let commands = &h.output().platform_output.commands;
    commands.iter().any(|c| matches!(c, egui::OutputCommand::OpenUrl(o) if o.url == url))
}

#[test]
fn the_menu_opens_about_and_looks_for_updates() {
    let mut h = with_updates(Settings::default, |_| Ok(Some([999, 0, 0])));
    let (send, _) = app(&mut h).connect_menu();
    send.send(Command::About).unwrap();
    settle(&mut h);
    shot(&mut h, "about");
    assert!(h.query_by_label("Download latest version").is_none(), "not searched yet");
    h.get_by_label("Explore the charts").click();
    h.step();
    assert!(opened(&h, "https://www.detailed-charts.com/"));
    send.send(Command::CheckForUpdates).unwrap();
    settle(&mut h);
    shot(&mut h, "about-update");
    h.get_by_label("Download latest version").click();
    h.step();
    assert!(opened(&h, "https://github.com/a/b/releases/latest"));
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert!(h.query_by_label("Close").is_none());
    // Putting it off hides the bar, but "About" still knows.
    h.get_by_label("Later").click();
    h.run_steps(3);
    h.get_by_label("About RusticPDF").click();
    h.run_steps(3);
    assert!(h.query_by_label("Download latest version").is_some());
    keys(&mut h, Key::Escape, 1);
    h.run_steps(3);
    assert!(h.query_by_label("Close").is_none());
    send.send(Command::Website).unwrap();
    h.step();
    assert!(opened(&h, "https://www.detailed-charts.com/"));
}

#[test]
fn about_shows_how_the_search_ended() {
    for (latest, answer) in [
        ((|_| Ok(None)) as fn(&str) -> _, "You already have the latest version."),
        (|_| Err(anyhow::anyhow!("no internet")), "Could not look for updates: no internet"),
    ] {
        let mut h = with_updates(Settings::default, latest);
        let (send, _) = app(&mut h).connect_menu();
        send.send(Command::CheckForUpdates).unwrap();
        settle(&mut h);
        assert!(h.query_by_label(answer).is_some());
        assert_eq!(app(&mut h).message_text(), None, "said only once");
    }
}

#[test]
fn about_ends_typing_and_keeps_the_text() {
    let mut h = start(Some("chrome.pdf"));
    let (send, _) = app(&mut h).connect_menu();
    let first = lines(&mut h, 0)[0].clone();
    let at = word(&mut h, &first);
    double_click(&mut h, at);
    h.event(Event::Text("Typed".into()));
    h.run_steps(2);
    send.send(Command::About).unwrap();
    settle(&mut h);
    let before = lines(&mut h, 0);
    assert!(before.iter().any(|l| l.contains("Typed")));
    keys(&mut h, Key::Delete, 1);
    assert_eq!(lines(&mut h, 0), before, "keys do nothing behind the window");
    shot(&mut h, "about-file");
}

#[test]
fn the_menus_do_the_same_as_the_keys() {
    let mut h = start(Some("chrome.pdf"));
    let (send, state) = app(&mut h).connect_menu();
    let choose = |h: &mut Ui, command| {
        send.send(command).unwrap();
        h.run_steps(3);
    };
    let on = |command| state.borrow().setting(command) == Some(true);
    let old = lines(&mut h, 0);
    let at = word(&mut h, &old[0]);
    click(&mut h, at);
    h.run_steps(20);
    choose(&mut h, Command::Delete);
    let shorter = lines(&mut h, 0);
    assert_eq!(shorter.len(), old.len() - 1);
    choose(&mut h, Command::Undo);
    assert_eq!(lines(&mut h, 0), old);
    choose(&mut h, Command::Redo);
    assert_eq!(lines(&mut h, 0), shorter);
    // Quitting asks about it, and nothing else can be chosen meanwhile.
    choose(&mut h, Command::Quit);
    assert!(h.query_by_label("Don't save").is_some());
    assert!(!state.borrow().allows(Command::Undo));
    choose(&mut h, Command::Undo);
    assert_eq!(lines(&mut h, 0), shorter);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(state.borrow().allows(Command::Undo));
    choose(&mut h, Command::Undo);
    // While typing, undo and copy belong to the text field.
    double_click(&mut h, at);
    h.run_steps(20);
    h.event(Event::Text("Typed".into()));
    h.run_steps(3);
    assert!(lines(&mut h, 0).iter().any(|l| l.contains("Typed")));
    choose(&mut h, Command::Undo);
    assert!(!lines(&mut h, 0).iter().any(|l| l.contains("Typed")));
    keys(&mut h, Key::Escape, 1);
    assert_eq!(lines(&mut h, 0), old);
    // Settings.
    choose(&mut h, Command::SelectBy(Granularity::Word));
    assert!(app(&mut h).granularity == Granularity::Word);
    assert!(on(Command::SelectBy(Granularity::Word)) && on(Command::MakeRoom));
    choose(&mut h, Command::MakeRoom);
    assert!(!on(Command::MakeRoom));
}

#[test]
fn the_window_has_menus_where_the_screen_has_none() {
    let mut h = start(Some("chrome.pdf"));
    app(&mut h).menus_in_window = true;
    settle(&mut h);
    let choose = |h: &mut Ui, path: &[&str]| {
        for name in path {
            // The menus are above buttons with the same name.
            let top = h.get_all_by_label(name).min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
            top.unwrap().click();
            h.run_steps(4);
        }
    };
    let old = lines(&mut h, 0);
    let at = word(&mut h, &old[0]);
    click(&mut h, at);
    h.run_steps(20);
    choose(&mut h, &["Edit"]);
    shot(&mut h, "menu-edit");
    choose(&mut h, &["Delete"]);
    assert_eq!(lines(&mut h, 0).len(), old.len() - 1);
    assert!(h.query_by_label("Cut").is_none(), "the menu closes");
    choose(&mut h, &["Edit", "Add Empty Page", "A4 (landscape)"]);
    let pdf = &app(&mut h).open.as_ref().unwrap().pdf;
    assert_eq!(pdf.page_box(pdf.pages()[1]).size(), (841.89, 595.28));
    choose(&mut h, &["File", "Exit"]);
    assert!(h.query_by_label("Don't save").is_some());
    choose(&mut h, &["Cancel", "Edit", "Select Text By"]);
    shot(&mut h, "menu-select-by");
    choose(&mut h, &["Word"]);
    assert!(app(&mut h).granularity == Granularity::Word);
    choose(&mut h, &["Help", "About RusticPDF"]);
    assert!(h.query_by_label("Explore the charts").is_some());
}

#[test]
fn a_search_without_a_result_is_answered_only_if_asked() {
    let newest = "You already have the latest version, ";
    for (latest, answer) in [
        ((|_| Ok(Some([0, 0, 1]))) as fn(&str) -> _, newest),
        (|_| Ok(None), newest),
        (|_| Err(anyhow::anyhow!("no internet")), "Could not look for updates: no internet"),
    ] {
        let mut h = with_updates(Settings::default, latest);
        app(&mut h).look_for_updates_daily();
        settle(&mut h);
        assert_eq!(app(&mut h).message_text(), None);
        h.get_by_label("Check for updates").click();
        settle(&mut h);
        assert!(app(&mut h).message_text().unwrap().starts_with(answer));
        assert!(h.query_by_label("Download").is_none());
    }
}

#[test]
fn another_search_is_possible_after_a_countdown() {
    let mut h = with_updates(Settings::default, |_| Ok(None));
    let (send, _) = app(&mut h).connect_menu();
    send.send(Command::CheckForUpdates).unwrap();
    settle(&mut h);
    shot(&mut h, "about-latest");
    assert!(h.query_all_by_label_contains("Check again in").next().is_some());
    assert!(h.query_all_by_label("Check for updates").next().is_none());
    let start = h.ctx.input(|i| i.time);
    while h.ctx.input(|i| i.time) < start + 5.5 {
        h.step();
    }
    assert!(h.query_all_by_label("Check for updates").next().is_some());
    assert!(h.query_by_label("You already have the latest version.").is_some());
}

#[test]
fn updates_are_searched_once_a_day_and_never_if_turned_off() {
    let path = std::env::temp_dir().join(format!("rusticpdf-updates-{}/settings.txt", std::process::id()));
    let open = || with_updates(|| Settings::load_from(path.clone()), |_| Ok(Some([999, 0, 0])));
    let found = |h: &mut Ui| {
        app(h).look_for_updates_daily();
        settle(h);
        h.query_by_label("Download").is_some()
    };
    assert!(found(&mut open()));
    assert!(!found(&mut open()), "already searched today");
    // The next day, but turned off.
    let mut settings = Settings::load_from(path.clone());
    settings.updates_checked = "2020-01-01".into();
    settings.save();
    let mut h = open();
    h.get_by_label("Check once a day").click();
    h.run_steps(2);
    assert!(!found(&mut h));
    assert!(!found(&mut open()), "still turned off after a restart");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn the_start_page_lists_the_files_opened_last() {
    let folder = std::env::temp_dir().join(format!("rusticpdf-recent-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let files = ["first.pdf", "second.pdf"].map(|name| folder.join(name));
    let open = || start_with(None, || Settings::load_from(folder.join("settings.txt")));
    let has_list = |h: &Ui| h.query_by_label("Recently opened").is_some();
    let mut h = open();
    assert!(!has_list(&h), "nothing was opened yet");
    for file in &files {
        std::fs::copy(fixture("chrome.pdf"), file).unwrap();
        app(&mut h).open_path(file);
    }
    std::fs::remove_file(&files[0]).unwrap();
    // After a restart. A file that is gone cannot be chosen.
    let mut h = open();
    shot(&mut h, "recent-files");
    assert!(has_list(&h));
    h.get_by_label("first.pdf").click();
    settle(&mut h);
    assert!(app(&mut h).open.is_none() && app(&mut h).message_text().is_none());
    // The menu has the same files.
    let (send, state) = app(&mut h).connect_menu();
    let can_open = |i| state.borrow().allows(Command::OpenRecent(i));
    assert!(can_open(0) && !can_open(1) && !can_open(2));
    send.send(Command::OpenRecent(0)).unwrap();
    settle(&mut h);
    assert_eq!(tabs(&mut h).1, files[1]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::W);
    settle(&mut h);
    h.get_by_label("second.pdf").click();
    settle(&mut h);
    assert_eq!(tabs(&mut h).1, files[1]);
    // Turning it off also clears it.
    send.send(Command::Settings).unwrap();
    settle(&mut h);
    h.get_by_label("Show recently opened files").click();
    h.run_steps(3);
    assert!(std::fs::read_to_string(folder.join("recent.txt")).unwrap().is_empty());
    let mut h = open();
    assert!(!has_list(&h));
    app(&mut h).open_path(&files[1]);
    assert!(!has_list(&open()));
    std::fs::remove_dir_all(&folder).unwrap();
}

const DEFAULT_APP: &str = "Make RusticPDF your default PDF app?";

/// A system where another app opens PDFs so far.
const OTHER_APP: System = System { is_default: || false, make_default: || Ok(true), opens_settings: false };

/// An app that was just started there.
fn with_default_app<'a>(settings: impl Fn() -> Settings + 'a, system: System) -> Ui<'a> {
    let mut h = start_with(None, settings);
    app(&mut h).default_app.system = Some(system);
    app(&mut h).offer_as_default();
    settle(&mut h);
    h
}

#[test]
fn it_offers_to_open_all_pdfs_until_the_user_never_wants_to_see_it_again() {
    let path = std::env::temp_dir().join(format!("rusticpdf-default-{}/settings.txt", std::process::id()));
    let open = || with_default_app(|| Settings::load_from(path.clone()), OTHER_APP);
    let is_asking = |h: &Ui| h.query_by_label(DEFAULT_APP).is_some();
    let mut h = open();
    shot(&mut h, "default-app");
    assert!(is_asking(&h));
    // A file from the Finder still opens in this window, behind the question.
    let files = app(&mut h).connect_files();
    files.send(fixture("chrome.pdf")).unwrap();
    settle(&mut h);
    assert!(is_asking(&h) && app(&mut h).open.is_some());
    h.get_by_label("Not now").click();
    settle(&mut h);
    assert!(!is_asking(&h));
    assert!(!is_asking(&open()), "only once a day");

    let mut settings = Settings::load_from(path.clone());
    settings.default_app_asked = "2020-01-01".into();
    settings.save();
    let mut h = open();
    h.get_by_label("Never show again").click();
    settle(&mut h);
    assert!(!is_asking(&h));
    assert_eq!(Settings::load_from(path.clone()).default_app_asked, "never");
    let mut h = open();
    assert!(!is_asking(&h));
    // The settings still have it.
    let (send, _) = app(&mut h).connect_menu();
    send.send(Command::Settings).unwrap();
    settle(&mut h);
    shot(&mut h, "settings");
    h.get_by_label("Make RusticPDF the default PDF app").click();
    settle(&mut h);
    assert_eq!(app(&mut h).message_text(), Some("PDFs now open with RusticPDF."));
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn becoming_the_default_app_says_how_it_went() {
    let fails = System { make_default: || Err(anyhow::anyhow!("not allowed")), ..OTHER_APP };
    let declined = System { make_default: || Ok(false), ..OTHER_APP };
    let on_windows = System { opens_settings: true, ..OTHER_APP };
    for (system, button, message) in [
        (OTHER_APP, "Set as default", "PDFs now open with RusticPDF."),
        (fails, "Set as default", "Could not make RusticPDF the default PDF app: not allowed"),
        (declined, "Set as default", "Nothing has changed. PDFs open with the same app as before."),
        (on_windows, "Open settings", "Choose RusticPDF for .pdf files in the settings."),
    ] {
        let mut h = with_default_app(Settings::default, system);
        h.get_by_label(button).click();
        settle(&mut h);
        assert_eq!(app(&mut h).message_text(), Some(message));
        assert!(h.query_by_label(DEFAULT_APP).is_none());
    }
    // Nothing to ask.
    let mut h = with_default_app(Settings::default, System { is_default: || true, ..OTHER_APP });
    assert!(h.query_by_label(DEFAULT_APP).is_none() && app(&mut h).message_text().is_none());
}

/// A line, a box of four filled lines with text in it, a gray area with text on
/// it, and a small table.
const SHAPES: &str = "1 w 1 0 0 RG 100 700 m 300 700 l S\n\
    0 g 100 500 200 1.5 re f 100 598.5 200 1.5 re f 100 500 1.5 100 re f 298.5 500 1.5 100 re f\n\
    0.8 g 350 500 150 100 re f 0 g\n\
    BT /F1 14 Tf 130 545 Td (Inside of a box) Tj ET BT /F1 14 Tf 370 545 Td (On gray) Tj ET\n\
    100 300 200 1 re f 100 340 200 1 re f 100 380 200 1 re f 100 300 1 81 re f 200 300 1 81 re f 299 300 1 81 re f\n";

fn open_shapes<'a>(name: &str, rotate: i32) -> Ui<'a> {
    open_page(content_page(&format!("shapes_{name}"), rotate, SHAPES))
}

fn at(h: &mut Ui, x: f64, y: f64) -> Pos2 {
    let page = scene(h, 0).page;
    app(h).screen_pos(page, (x, y)).unwrap()
}

/// Click a point of the page and get the selected shape.
fn select_shape(h: &mut Ui, x: f64, y: f64) -> Shape {
    let p = at(h, x, y);
    click(h, p);
    h.run_steps(2);
    app(h).shape().unwrap_or_else(|| panic!("no shape at {x}, {y}"))
}

/// Left, bottom, right and top of a drawing.
fn edges(h: &mut Ui, drawing: usize) -> [f64; 4] {
    let b = scene(h, 0).drawings[drawing].paint.as_ref().unwrap().extent;
    [b.x0, b.y0, b.x1, b.y1].map(|v| (v * 100.0).round() / 100.0)
}

#[test]
fn text_has_priority_over_shapes() {
    let mut h = open_shapes("priority", 0);
    for text in ["Inside", "On"] {
        let p = word(&mut h, text);
        click(&mut h, p);
        assert!(app(&mut h).selected.as_ref().unwrap().sel.is_text(), "{text}");
    }
    assert_eq!(select_shape(&mut h, 360.0, 510.0).kind, Kind::Area);
    // Also while the shape is selected, and when dragging.
    for (x, y, text) in [(100.5, 520.0, "Inside"), (360.0, 510.0, "On")] {
        select_shape(&mut h, x, y);
        let p = word(&mut h, text);
        drag(&mut h, p, &[p + vec2(10.0, 0.0), p + vec2(20.0, 0.0)]);
        settle(&mut h);
        assert!(app(&mut h).selected.as_ref().unwrap().sel.is_text(), "{text}");
        assert!((word(&mut h, text) - p - vec2(20.0, 0.0)).length() < 0.5, "{text}");
    }
    assert_eq!((edges(&mut h, 1), edges(&mut h, 5)), ([100.0, 500.0, 300.0, 501.5], [350.0, 500.0, 500.0, 600.0]));
    // An empty box is not in the way of what is in it.
    let p = at(&mut h, 200.0, 520.0);
    click(&mut h, p);
    assert!(app(&mut h).selected.is_none());
}

#[test]
fn a_line_is_pulled_longer_at_its_end() {
    for rotate in [0, 90] {
        let mut h = open_shapes("line", rotate);
        let line = select_shape(&mut h, 200.0, 701.0);
        assert_eq!((line.kind, line.thickness), (Kind::Line, Some(1.0)));
        if rotate == 0 {
            shot(&mut h, "40_line");
        }
        // The other direction is ignored.
        let (from, to) = (at(&mut h, 300.0, 700.0), at(&mut h, 400.0, 720.0));
        drag(&mut h, from, &[from + (to - from) / 2.0, to]);
        settle(&mut h);
        assert_eq!(edges(&mut h, 0), [100.0, 700.0, 400.0, 700.0], "rotate {rotate}");
        let line = app(&mut h).shape().unwrap();
        assert!((line.width - 300.0).abs() < 0.01 && line.thickness == Some(1.0), "{line:?}");
        let (from, to) = (at(&mut h, 100.0, 700.0), at(&mut h, 150.0, 700.0));
        drag(&mut h, from, &[from + (to - from) / 2.0, to]);
        settle(&mut h);
        assert_eq!(edges(&mut h, 0), [150.0, 700.0, 400.0, 700.0], "rotate {rotate}");
        app(&mut h).undo();
        app(&mut h).undo();
        assert_eq!(edges(&mut h, 0), [100.0, 700.0, 300.0, 700.0]);
        assert!(!dirty(&mut h));
    }
}

#[test]
fn a_box_of_four_lines_grows_as_a_whole() {
    let mut h = open_shapes("box", 0);
    let all = select_shape(&mut h, 100.5, 550.0);
    assert_eq!((all.kind, all.width, all.height, all.thickness), (Kind::Frame, 200.0, 100.0, Some(1.5)));
    shot(&mut h, "41_box");
    let (from, to) = (at(&mut h, 300.0, 500.0), at(&mut h, 330.0, 460.0));
    drag(&mut h, from, &[from + (to - from) / 2.0, to]);
    settle(&mut h);
    // Bottom, top, left and right; all as thick as before.
    let now: Vec<_> = (1..5).map(|i| edges(&mut h, i)).collect();
    assert_eq!(now[0], [100.0, 460.0, 330.0, 461.5]);
    assert_eq!(now[1], [100.0, 598.5, 330.0, 600.0]);
    assert_eq!(now[2], [100.0, 460.0, 101.5, 600.0]);
    assert_eq!(now[3], [328.5, 460.0, 330.0, 600.0]);
    shot(&mut h, "42_box_grown");
    // Moved and deleted as a whole, too.
    let (from, to) = (at(&mut h, 101.0, 560.0), at(&mut h, 111.0, 565.0));
    drag(&mut h, from, &[from + (to - from) / 2.0, to]);
    settle(&mut h);
    assert_eq!(edges(&mut h, 3), [110.0, 465.0, 111.5, 605.0]);
    keys(&mut h, Key::Delete, 1);
    settle(&mut h);
    assert_eq!(scene(&mut h, 0).drawings.len(), 1 + 1 + 6);
    assert_eq!(lines(&mut h, 0), ["Inside of a box", "On gray"]);
}

#[test]
fn lines_of_a_table_are_selected_one_by_one() {
    let mut h = open_shapes("table", 0);
    for (x, y, size) in [(150.0, 340.5, 200.0), (200.5, 320.0, 81.0), (100.5, 360.0, 81.0)] {
        let line = select_shape(&mut h, x, y);
        assert_eq!(line.kind, Kind::Line);
        assert!((line.width - size).abs() < 0.01, "{line:?}");
    }
}

#[test]
fn an_area_can_be_stretched_to_one_side() {
    let mut h = open_shapes("area", 0);
    select_shape(&mut h, 360.0, 510.0);
    shot(&mut h, "43_area");
    // The panel shows the color as it is on the page.
    let image = h.render().unwrap();
    let grays = image.enumerate_pixels().filter(|(x, _, p)| *x > 1950 && p.0 == [204, 204, 204, 255]).count();
    assert!(grays > 1000, "{grays}");
    let (from, to) = (at(&mut h, 425.0, 600.0), at(&mut h, 440.0, 650.0));
    drag(&mut h, from, &[from + (to - from) / 2.0, to]);
    settle(&mut h);
    assert_eq!(edges(&mut h, 5), [350.0, 500.0, 500.0, 650.0]);
    // Never through itself.
    let (from, to) = (at(&mut h, 500.0, 575.0), at(&mut h, 200.0, 575.0));
    drag(&mut h, from, &[from + (to - from) / 2.0, to]);
    settle(&mut h);
    assert_eq!(edges(&mut h, 5), [350.0, 500.0, 351.0, 650.0]);
}

#[test]
fn color_and_thickness_of_a_line_can_be_changed() {
    let mut h = open_shapes("color", 0);
    select_shape(&mut h, 200.0, 700.0);
    app(&mut h).set_style("Thickness", |s| s.thickness = Some(4.0));
    app(&mut h).set_style("Change color", |s| s.stroke = Some([0.0, 0.0, 1.0]));
    app(&mut h).finish_adjust();
    settle(&mut h);
    let line = app(&mut h).shape().unwrap();
    assert_eq!((line.thickness, line.stroke), (Some(4.0), Some([0.0, 0.0, 1.0])));
    assert_eq!(edges(&mut h, 0), [100.0, 700.0, 300.0, 700.0]);
    shot(&mut h, "44_thick");
    // What is painted next keeps its own look.
    let next = select_shape(&mut h, 100.5, 550.0);
    assert_eq!(next.fill, Some([0.0; 3]));
    app(&mut h).undo();
    app(&mut h).undo();
    assert!(!dirty(&mut h));
}

// ---- fonts ---------------------------------------------------------------

/// A family with wide letters that this computer has.
fn mono(h: &mut Ui) -> String {
    let fonts = &mut app(h).open.as_mut().unwrap().pdf.fonts;
    let all: Vec<&str> = fonts.families().collect();
    let found = ["Courier New", "Liberation Mono", "DejaVu Sans Mono"].into_iter().find(|f| all.contains(f));
    found.expect("no font with a fixed width").into()
}

/// Font of the first letter of a word on the first page.
fn font_of(h: &mut Ui, text: &str) -> String {
    let s = scene(h, 0);
    let find = |i| Some((i, s.text(i, 0..s.lines[i].units.len()).find(text)?));
    let (line, at) = (0..s.lines.len()).find_map(find).unwrap_or_else(|| panic!("{text} not found"));
    s.fonts[s.run_of(line, &(at..at + 1)).font].name.clone()
}

fn is_mono(h: &mut Ui, text: &str) -> bool {
    ["Courier", "Mono"].iter().any(|n| font_of(h, text).contains(n))
}

#[test]
fn a_font_is_chosen_from_the_list() {
    let mut h = open_paragraph("font", 0, &PARAGRAPH);
    let family = mono(&mut h);
    let before = trimmed(&mut h).join(" ");
    let p = word(&mut h, "column");
    click(&mut h, p);
    h.run_steps(3);
    h.get_by_label("Change the font").click();
    h.run_steps(5);
    shot(&mut h, "90_fonts");
    h.event(Event::Text(family.to_uppercase()));
    h.run_steps(3);
    shot(&mut h, "91_fonts_found");
    h.get_by_label(&family).click();
    h.run_steps(5);
    assert!(h.query_by_label(&family).is_none(), "the list is closed");
    shot(&mut h, "92_font_changed");
    // The whole paragraph, but not the next one. Wider letters need more lines.
    for w in ["This", "column", "ends"] {
        assert!(is_mono(&mut h, w), "{w}: {}", font_of(&mut h, w));
    }
    assert!(!is_mono(&mut h, "Another"));
    let lines = trimmed(&mut h);
    assert!(lines.len() > PARAGRAPH.len(), "{lines:#?}");
    assert_eq!(lines.join(" "), before);
    assert_eq!(selected_text(&mut h).len(), lines.len() - 1);
    // Words from different lines are as far apart as all others.
    let (were, wrapped, at) = (word(&mut h, "were").x, word(&mut h, "wrapped").x, word(&mut h, "at the edge").x);
    let letter = (wrapped - were) / 5.0;
    assert!((at - wrapped - 8.0 * letter).abs() < 0.1 * letter, "{were} {wrapped} {at}");
    // One step to undo.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(trimmed(&mut h), PARAGRAPH.map(|p| p.3));
    assert!(!is_mono(&mut h, "column") && !dirty(&mut h));
}

#[test]
fn a_selected_word_gets_its_own_font() {
    let mut h = open_paragraph("word_font", 0, &PARAGRAPH);
    app(&mut h).granularity = Granularity::Word;
    let family = mono(&mut h);
    let p = word(&mut h, "few");
    click(&mut h, p);
    app(&mut h).set_font(family);
    h.run_steps(3);
    shot(&mut h, "93_word_font");
    assert_eq!(["has", "few", "lines"].map(|w| is_mono(&mut h, w)), [false, true, false]);
    assert_eq!(selected_text(&mut h), ["few"]);
    assert_eq!(trimmed(&mut h).join(" "), PARAGRAPH.map(|p| p.3).join(" "));
}

#[test]
fn marked_words_keep_their_font_while_typing() {
    let mut h = open_paragraph("mark_font", 0, &PARAGRAPH);
    let family = mono(&mut h);
    let p = word(&mut h, "column");
    double_click(&mut h, p);
    app(&mut h).set_font(family);
    h.run_steps(3);
    let all = |h: &mut Ui| ["edge", "column", "program"].map(|w| is_mono(h, w));
    assert_eq!(all(&mut h), [false, true, false]);
    // Also with more text in front of it.
    h.run_steps(20);
    let p = word(&mut h, "few");
    double_click(&mut h, p);
    type_slowly(&mut h, "surprisingly large number of");
    assert_eq!(all(&mut h), [false, true, false]);
    keys(&mut h, Key::Enter, 1);
    assert_eq!(all(&mut h), [false, true, false]);
    // What is typed into it later gets the same font.
    h.run_steps(20);
    let p = word(&mut h, "column");
    double_click(&mut h, p);
    type_slowly(&mut h, "Quiz");
    assert_eq!(["edge", "Quiz", "program"].map(|w| is_mono(&mut h, w)), [false, true, false]);
}

#[test]
fn the_list_of_fonts_takes_the_keys_while_typing() {
    let mut h = open_paragraph("font_keys", 0, &PARAGRAPH);
    let family = mono(&mut h);
    let p = word(&mut h, "few");
    click_twice(&mut h, p);
    h.get_by_label("Change the font").click();
    h.run_steps(5);
    h.event(Event::Text("no such font".into()));
    h.run_steps(3);
    assert!(h.query_by_label("No font with this name").is_some());
    // Neither of these ends typing on the page.
    keys(&mut h, Key::Enter, 1);
    keys(&mut h, Key::Escape, 1);
    h.run_steps(3);
    assert!(h.query_by_label("No font with this name").is_none(), "the list is closed");
    assert!(h.query_by_label("Editing text").is_some(), "Escape was for the list");
    h.get_by_label("Change the font").click();
    h.run_steps(5);
    h.event(Event::Text(family));
    h.run_steps(3);
    keys(&mut h, Key::Enter, 1);
    h.run_steps(3);
    assert!(h.query_by_label("Editing text").is_some(), "Enter was for the list");
    assert!(is_mono(&mut h, "column"));
    keys(&mut h, Key::Enter, 1);
    assert_eq!(trimmed(&mut h).join(" "), PARAGRAPH.map(|p| p.3).join(" "));
}

#[test]
fn handwriting_becomes_one_shape() {
    let mut h = open_page(blank("handwriting", &[(595, 842)]));
    let write = |h: &mut Ui| {
        click_button(h, "Add");
        click_button(h, "Handwriting");
        let at = on_page(h, 0, 200.0, 300.0);
        let wave: Vec<Pos2> =
            (1..=30).map(|i| at + vec2(i as f32 * 5.0, (i as f32 * 0.7).sin() * 30.0)).collect();
        drag(h, at, &wave);
        let dot = on_page(h, 0, 250.0, 200.0);
        click(h, dot);
    };
    // Esc leaves nothing behind.
    write(&mut h);
    keys(&mut h, Key::Escape, 1);
    assert!(scene(&mut h, 0).drawings.is_empty() && !dirty(&mut h));

    write(&mut h);
    shot(&mut h, "handwriting");
    assert!(!dirty(&mut h), "it is not finished yet");
    click_button(&mut h, "Other color");
    shot(&mut h, "handwriting-color");
    keys(&mut h, Key::Escape, 1);
    assert!(h.query_by_label("Done").is_some(), "Escape was for the color picker");
    // Undo only takes back the dot.
    app(&mut h).undo();
    keys(&mut h, Key::Enter, 1);
    let s = scene(&mut h, 0);
    let shape = Shape::of(&s, &[0]).unwrap();
    assert!(s.drawings.len() == 1 && dirty(&mut h));
    assert!(shape.height < 90.0 && shape.thickness.is_some_and(|t| near(t, 1.8)), "{shape:?}");
    assert_eq!(app(&mut h).selected.as_ref().unwrap().sel, Selection::Drawing(vec![0]));
    app(&mut h).undo();
    assert!(scene(&mut h, 0).drawings.is_empty());
}

#[test]
fn a_protected_file_asks_for_its_password() {
    let path = blank("protected", &[(595, 842)]);
    let mut pdf = Pdf::open_path(&path, &ENGINE).unwrap();
    pdf.set_password(Some("secret".into()));
    pdf.save(&path, &ENGINE).unwrap();

    let mut h = start(None);
    app(&mut h).open_path(&path);
    settle(&mut h);
    let enter = |h: &mut Ui, password: &str| {
        h.event(Event::Text(password.into()));
        h.run_steps(2);
        keys(h, Key::Enter, 1);
        settle(h);
    };
    enter(&mut h, "wrong");
    assert!(app(&mut h).open.is_none() && h.query_by_label("This password is wrong.").is_some());
    shot(&mut h, "password-wrong");
    enter(&mut h, "secret");
    assert!(app(&mut h).open.as_ref().is_some_and(|o| o.pdf.has_password()));
    std::fs::remove_file(path).unwrap();
}

// ---- searching -----------------------------------------------------------

fn search_for(h: &mut Ui, text: &str) {
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run_steps(3);
    h.event(Event::Text(text.into()));
    settle(h);
}

#[test]
fn text_is_found_on_all_pages() {
    let page = |i: usize| text(72.0, 700.0, &format!("Chapter {i}")) + &text(72.0, 100.0, "The needle is here");
    let contents: Vec<String> = (1..=4).map(|i| if i == 2 { text(72.0, 700.0, "Nothing") } else { page(i) }).collect();
    let mut h = open_pages("search", 0, &contents, None);
    search_for(&mut h, "NEEDLE");
    shot(&mut h, "search");
    assert!(h.query_by_label("1 of 3").is_some());
    // The place is in view, although it is at the end of a page.
    let is_visible = |h: &mut Ui, page: usize| {
        let at = on_page(h, page, 100.0, 742.0);
        app(h).page_area().contains(at)
    };
    assert!(is_visible(&mut h, 0));
    keys(&mut h, Key::Enter, 1);
    settle(&mut h);
    assert!(h.query_by_label("2 of 3").is_some() && is_visible(&mut h, 2));
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    settle(&mut h);
    assert!(h.query_by_label("1 of 3").is_some() && is_visible(&mut h, 0));
    // After the first one comes the last one.
    h.get_by_label("Previous").click();
    settle(&mut h);
    assert!(h.query_by_label("3 of 3").is_some() && is_visible(&mut h, 3));
    // Opened again, the field is ready for another word.
    search_for(&mut h, "Haystack");
    assert!(h.query_by_label("Not found").is_some());
    assert!(!dirty(&mut h));
    keys(&mut h, Key::Escape, 1);
    assert!(h.query_by_label("Not found").is_none());
}

#[test]
fn all_places_are_in_a_list() {
    let page = |i: usize| text(72.0, 700.0, &format!("Chapter {i}")) + &text(72.0, 100.0, &format!("Needle {i} is here"));
    let contents: Vec<String> = (1..=4).map(page).collect();
    let mut h = open_pages("search_list", 0, &contents, None);
    search_for(&mut h, "needle");
    shot(&mut h, "search-list");
    assert!(h.query_by_label("Page 3").is_some() && h.query_by_label("Nothing selected").is_none());
    h.get_by_label("Chapter 3 Needle 3 is here").click();
    settle(&mut h);
    assert!(h.query_by_label("3 of 4").is_some());
    let at = on_page(&mut h, 2, 100.0, 742.0);
    assert!(app(&mut h).page_area().contains(at));
    // The number of a place can be typed.
    type_in_toolbar(&mut h, "Found place", "2", Key::Enter);
    assert!(h.query_by_label("2 of 4").is_some());
    let at = on_page(&mut h, 1, 100.0, 742.0);
    assert!(app(&mut h).page_area().contains(at));
    // Esc only cancels the number, and too large ones lead to the last place.
    type_in_toolbar(&mut h, "Found place", "3", Key::Escape);
    assert!(h.query_by_label("2 of 4").is_some());
    type_in_toolbar(&mut h, "Found place", "99", Key::Enter);
    assert!(h.query_by_label("4 of 4").is_some());
    // The panel with the list can be folded away.
    h.get_by_label("Hide this panel").click();
    settle(&mut h);
    assert!(h.query_by_label("Page 3").is_none());
    h.get_by_label("List").click();
    settle(&mut h);
    assert!(h.query_by_label("Page 3").is_some());
    keys(&mut h, Key::Escape, 1);
    assert!(h.query_by_label("Page 3").is_none());
}

#[test]
fn the_list_can_show_only_the_pages() {
    let page = |i: usize| (0..i).map(|n| text(72.0, 700.0 - 100.0 * n as f64, "Needle")).collect::<String>();
    let mut h = open_pages("search_pages", 0, &[page(1), page(0), page(3)], None);
    search_for(&mut h, "needle");
    click_button(&mut h, "Only pages");
    shot(&mut h, "search-pages");
    assert!(h.query_by_label("Page 1, 1 place").is_some() && h.query_by_label("Page 2, 0 places").is_none());
    // A click goes to the first place on the page.
    h.get_by_label("Page 3, 3 places").click();
    settle(&mut h);
    assert!(h.query_by_label("2 of 4").is_some());
    click_button(&mut h, "All places");
    assert!(h.query_by_label("Page 3, 3 places").is_none() && h.query_by_label("Page 3").is_some());
}

#[test]
fn the_search_can_be_limited_to_links() {
    let content = text(72.0, 700.0, "See our website") + &text(72.0, 600.0, "Our other text");
    let mut h = open_pages("search_links", 0, &[content.clone(), content], Some([70, 695, 170, 715]));
    search_for(&mut h, "our");
    assert!(h.query_by_label("1 of 4").is_some());
    click_button(&mut h, "Only links");
    settle(&mut h);
    shot(&mut h, "search-links");
    assert!(h.query_by_label("1 of 1").is_some());
    assert!(h.query_by_label("See our website – example.com").is_some());
    // The address counts, too, and without a text there are all links.
    search_for(&mut h, "EXAMPLE.com");
    assert!(h.query_by_label("1 of 1").is_some());
    search_for(&mut h, "other");
    assert!(h.query_by_label("Not found").is_some());
    keys(&mut h, Key::Escape, 1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run_steps(3);
    click_button(&mut h, "Only links");
    settle(&mut h);
    assert!(h.query_by_label("1 of 1").is_some());
    click_button(&mut h, "Only links");
    settle(&mut h);
    assert!(h.query_by_label("1 of 1").is_none(), "nothing is searched for");
}

#[test]
fn a_folded_panel_opens_for_the_search() {
    let mut h = open_pages("search_panel", 0, &[text(72.0, 700.0, "Needle")], None);
    let is_open = |h: &Ui| h.query_by_label("Hide this panel").is_some();
    let fold = |h: &mut Ui| {
        h.get_by_label("Hide this panel").click();
        h.run_steps(3);
        // Or a tooltip with the same text could appear.
        h.event(Event::PointerGone);
        settle(h);
    };
    let end_search = |h: &mut Ui| {
        keys(h, Key::Escape, 1);
        settle(h);
    };
    fold(&mut h);
    let wide = app(&mut h).page_area().width();
    // Only once there is something to show.
    search_for(&mut h, "x");
    assert!(!is_open(&h));
    search_for(&mut h, "need");
    assert!(is_open(&h) && h.query_by_label("Search results").is_some());
    assert!(app(&mut h).page_area().width() < wide - 200.0);
    search_for(&mut h, "x");
    assert!(is_open(&h) && h.query_by_label("Nothing selected").is_none());
    end_search(&mut h);
    assert!(!is_open(&h) && app(&mut h).page_area().width() == wide);
    // Folded away during the search, it stays like that until the next one.
    search_for(&mut h, "need");
    fold(&mut h);
    search_for(&mut h, "needle");
    assert!(!is_open(&h));
    end_search(&mut h);
    search_for(&mut h, "need");
    assert!(is_open(&h));
    end_search(&mut h);
    // Turned off, it only opens with the button.
    let (send, _state) = app(&mut h).connect_menu();
    send.send(Command::Settings).unwrap();
    settle(&mut h);
    shot(&mut h, "settings-search");
    h.get_by_label("Open the side panel for search results").click();
    h.run_steps(3);
    end_search(&mut h);
    search_for(&mut h, "need");
    assert!(!is_open(&h));
    h.get_by_label("List").click();
    settle(&mut h);
    assert!(is_open(&h));
    end_search(&mut h);
    assert!(!is_open(&h));
}

#[test]
fn the_search_follows_changes_of_the_text() {
    let mut h = open_texts("search_changes", 0, &[(72.0, 700.0, 14.0, "One two"), (72.0, 600.0, 14.0, "Two three")]);
    search_for(&mut h, "two");
    assert!(h.query_by_label("1 of 2").is_some());
    let at = word(&mut h, "Two three");
    click(&mut h, at);
    keys(&mut h, Key::Delete, 1);
    settle(&mut h);
    assert!(h.query_by_label("1 of 1").is_some());
    app(&mut h).undo();
    settle(&mut h);
    assert!(h.query_by_label("1 of 2").is_some());
    // Esc first ends what is selected.
    click(&mut h, at);
    keys(&mut h, Key::Escape, 1);
    assert!(h.query_by_label("1 of 2").is_some());
    keys(&mut h, Key::Escape, 1);
    assert!(h.query_by_label("1 of 2").is_none());
}

// ---- recognizing text ----------------------------------------------------

/// A page that shows another one as a picture.
fn open_scan<'a>(name: &str) -> Ui<'a> {
    let original = Pdf::open_path(&fixture("chrome.pdf"), &ENGINE).unwrap();
    let bytes = original.single_page(original.pages()[0]);
    let size = [1224u32, 1584];
    let view = View { page_px: size.map(|v| v as f32), origin: [0.0; 2], size };
    let drawn = ENGINE.run(move |p| p.render(&bytes, 0, view)).unwrap();
    let pixels = image::RgbaImage::from_raw(size[0], size[1], drawn.rgba).unwrap();
    let file = picture_file(&format!("{name}.png"), &image::DynamicImage::ImageRgba8(pixels));
    let picture = NewPicture::read(std::fs::read(&file).unwrap()).unwrap();
    std::fs::remove_file(file).unwrap();
    let (mut h, _) = open_blank(name, &[(612, 792)]);
    let empty = scene(&mut h, 0);
    let pdf = &mut app(&mut h).open.as_mut().unwrap().pdf;
    rusticpdf::edit::add_picture(pdf, &empty, picture, (0.0, 0.0), (612.0, 792.0)).unwrap();
    pdf.commit("Scan");
    h
}

fn recognize(h: &mut Ui, choice: &str) {
    h.get_by_label("OCR").click();
    settle(h);
    h.get_by_label(choice).click();
    // Slow computers need longer than for drawing.
    for _ in 0..40 {
        settle(h);
        if app(h).is_idle() {
            break;
        }
    }
}

#[test]
fn scans_become_text_that_can_be_found_and_edited() {
    let mut h = open_scan("scan");
    search_for(&mut h, "brown fox jumps");
    assert!(h.query_by_label("Not found").is_some());
    recognize(&mut h, "This page (1)");
    assert_eq!(app(&mut h).message_text(), Some("Recognized the text of 1 page. Now it can be edited."));
    shot(&mut h, "recognized");
    assert!(h.query_by_label("1 of 1").is_some());
    assert!(lines(&mut h, 0).iter().any(|l| l.contains("Quarterly report")));
    recognize(&mut h, "All pages (1)");
    let message = app(&mut h).message_text().unwrap().to_string();
    assert!(message.starts_with("No more text was found.") && message.contains("rotate the page"), "{message}");
    // It is a single change.
    app(&mut h).undo();
    settle(&mut h);
    assert!(h.query_by_label("1 of 1").is_none());
    assert!(lines(&mut h, 0).is_empty());
}

#[test]
fn unclear_words_of_a_scan_are_read_twice() {
    let mut h = open_scan("twice");
    let page = scene(&mut h, 0);
    let scan = Scan::of(&app(&mut h).open.as_ref().unwrap().pdf, &page).unwrap();
    let title = |reader: Reader| {
        let lines = scan.read(&ENGINE, &reader).unwrap();
        let says = |l: &rusticpdf::ocr::Line| l.words.iter().map(|w| w.text.clone()).collect::<Vec<_>>().join(" ");
        lines.into_iter().find(|l| says(l) == "Quarterly report").expect("the title is read").words.iter().map(|w| w.start).collect::<Vec<_>>()
    };
    let once = title(Reader::load().unwrap());
    // No letter is that certain, so this is every word.
    let twice = title(Reader::load().unwrap().reading_again_below(1.1).unwrap());
    assert_eq!(once, twice, "the words stay where they are");
}

#[test]
fn reading_scans_twice_can_be_turned_off() {
    let path = std::env::temp_dir().join(format!("rusticpdf-twice-{}/settings.txt", std::process::id()));
    let mut h = start_with(None, || Settings::load_from(path.clone()));
    let (send, _state) = app(&mut h).connect_menu();
    send.send(Command::Settings).unwrap();
    settle(&mut h);
    shot(&mut h, "settings-scans");
    let is_shown = |h: &Ui| h.query_by_label_contains("The lower you set it").is_some();
    assert!(is_shown(&h));
    h.get_by_label("Read unclear words of scans twice").click();
    h.run_steps(3);
    assert!(!is_shown(&h));
    let mut settings = Settings::load_from(path.clone());
    assert!(!settings.reads_twice && settings.uncertainty == 20);
    (settings.reads_twice, settings.uncertainty) = (true, 35);
    settings.save();
    let settings = Settings::load_from(path.clone());
    assert!(settings.reads_twice && settings.uncertainty == 35);
    // Somebody may have changed the file.
    for (text, uncertainty) in [("uncertainty=0", 0), ("uncertainty=95", 90), ("uncertainty=high", 20)] {
        std::fs::write(&path, text).unwrap();
        assert_eq!(Settings::load_from(path.clone()).uncertainty, uncertainty);
    }
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn the_settings_stay_where_they_are_while_their_slider_moves() {
    let path = std::env::temp_dir().join(format!("rusticpdf-slider-{}/settings.txt", std::process::id()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    // These numbers are not equally wide.
    let places = [9, 11, 20, 90].map(|uncertainty| {
        std::fs::write(&path, format!("uncertainty={uncertainty}")).unwrap();
        let mut h = start_with(None, || Settings::load_from(path.clone()));
        let (send, _state) = app(&mut h).connect_menu();
        send.send(Command::Settings).unwrap();
        settle(&mut h);
        h.get_by_label("Read unclear words of scans twice").rect()
    });
    assert!(places.iter().all(|p| *p == places[0]), "{places:?}");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn scans_on_their_side_and_upside_down_are_read_too() {
    for degrees in [90, 180, 270] {
        let mut h = open_scan(&format!("turned_{degrees}"));
        let pdf = &mut app(&mut h).open.as_mut().unwrap().pdf;
        let page = pdf.pages()[0];
        pdf.rotate_pages(&HashSet::from([page]), degrees);
        pdf.commit("Turn");
        settle(&mut h);
        recognize(&mut h, "This page (1)");
        shot(&mut h, &format!("recognized_turned_{degrees}"));
        let read = scene(&mut h, 0);
        assert_eq!(read.page_box.rotate, degrees, "the page stays as it is");
        let says = |l: &&Line| l.units.iter().map(|u| &u.text[..]).collect::<String>().contains("Quarterly report");
        let (message, all) = (app(&mut h).message_text().map(str::to_string), lines(&mut h, 0));
        let title = read.lines.iter().find(says).unwrap_or_else(|| panic!("no title at {degrees}°: {message:?} {all:#?}"));
        // In the direction of the scan, and at the top of it.
        let (_, y) = quad_center(&title.quad());
        assert!(title.frame.angle_deg().abs() < 0.5 && y > 600.0, "{degrees}°: {:?}", title.frame);
    }
}

#[test]
fn columns_of_a_scan_stay_apart_even_if_they_almost_touch() {
    let cells = [text(72.0, 700.0, "NAME@EXAMPLE.CO"), text(208.0, 700.0, "DES DOS IP")];
    let mut h = open_pages("no_scan_columns", 0, &[cells.concat()], None);
    assert_eq!(trimmed(&mut h).len(), 1, "the gap alone does not tell");
    let marked: String = cells.iter().zip(1..).map(|(cell, number)| format!("/EdScan{number} MP\n{cell}")).collect();
    let mut h = open_pages("scan_columns", 0, &[marked], None);
    assert_eq!(trimmed(&mut h), ["NAME@EXAMPLE.CO", "DES DOS IP"]);
    let beside = extent(&mut h, "DES DOS IP");
    type_at_end(&mut h, "NAME", "M");
    keys(&mut h, Key::Enter, 1);
    // They still know it after the text was written again.
    let mut now = trimmed(&mut h);
    now.sort();
    assert_eq!(now, ["DES DOS IP", "NAME@EXAMPLE.COM"]);
    assert_eq!(extent(&mut h, "DES DOS IP"), beside);
}

#[test]
fn nothing_moves_onto_unclear_lines_of_a_scan() {
    for is_unclear in [false, true] {
        let mut h = open_scan("unclear_below");
        let before = scene(&mut h, 0);
        let pdf = &mut app(&mut h).open.as_mut().unwrap().pdf;
        let mut unsure = Scan::of(pdf, &before).unwrap().read(&ENGINE, &Reader::load().unwrap()).unwrap();
        recognize(&mut h, "This page (1)");
        if is_unclear {
            // The last line, as if it was too unclear to be edited.
            unsure.retain(|l| l.words.iter().any(|w| w.text.contains("AVATAR")));
            assert_eq!(unsure.len(), 1);
            let pdf = &mut app(&mut h).open.as_mut().unwrap().pdf;
            let page = TracedPage { unsure, ..TracedPage::default() };
            add_traced(pdf, &ENGINE.std_widths, &[(before.page, page)]).unwrap();
            pdf.commit("Unclear");
            settle(&mut h);
        }
        let below = height(&mut h, 0, "The quick");
        type_at_end(&mut h, "report", "");
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        h.run_steps(2);
        type_slowly(&mut h, "New");
        keys(&mut h, Key::Enter, 1);
        assert!(trimmed(&mut h).iter().any(|l| l == "New"));
        let moved = below - height(&mut h, 0, "The quick");
        assert!(if is_unclear { moved.abs() < 0.01 } else { moved > 5.0 }, "{is_unclear}: {moved}");
    }
}

/// Choose in the menu of the scanner that the background goes, and close it again.
fn remove_background(h: &mut Ui) {
    h.get_by_label("OCR").click();
    settle(h);
    click_button(h, "Remove");
    shot(h, "remove_background");
    h.key_press(Key::Escape);
    settle(h);
}

/// Whether the scan of [`open_scan`] would be in the saved file.
fn has_scan(h: &mut Ui) -> bool {
    let saved = Pdf::open(&app(h).open.as_ref().unwrap().pdf.to_bytes().unwrap(), &ENGINE).unwrap();
    let is_scan = |s: &lopdf::Stream| s.dict.get(b"Width").and_then(lopdf::Object::as_i64).is_ok_and(|w| w == 1224);
    saved.doc.objects.values().filter_map(|o| o.as_stream().ok()).any(is_scan)
}

#[test]
fn the_background_of_a_scan_can_go() {
    let mut h = open_scan("background");
    assert!(has_scan(&mut h));
    remove_background(&mut h);
    recognize(&mut h, "This page (1)");
    let message = app(&mut h).message_text().unwrap().to_string();
    assert!(message.starts_with("Recognized the text of 1 page.") && !message.contains("background"), "{message}");
    shot(&mut h, "background_gone");
    assert!(lines(&mut h, 0).iter().any(|l| l.contains("Quarterly report")));
    let read = scene(&mut h, 0);
    // The colored box is still there, but nothing as large as the page.
    assert!(!read.pictures.is_empty());
    assert!(read.pictures.iter().all(|p| !p.is_patch && p.matrix.det().abs() < 0.5 * 612.0 * 792.0));
    assert!(!has_scan(&mut h));
    // It is a single change, too.
    app(&mut h).undo();
    settle(&mut h);
    assert!(lines(&mut h, 0).is_empty() && has_scan(&mut h));
}

#[test]
fn the_background_can_go_after_the_text_was_recognized() {
    let mut h = open_scan("background_later");
    recognize(&mut h, "This page (1)");
    let with_scan = lines(&mut h, 0);
    assert!(scene(&mut h, 0).pictures.iter().any(|p| p.is_patch));
    remove_background(&mut h);
    recognize(&mut h, "This page (1)");
    let read = scene(&mut h, 0);
    assert!(read.pictures.iter().all(|p| !p.is_patch && p.matrix.det().abs() < 0.5 * 612.0 * 792.0));
    let now = lines(&mut h, 0);
    assert!(with_scan.iter().all(|l| now.iter().filter(|n| *n == l).count() == 1), "{with_scan:?} {now:?}");
}

#[test]
fn what_was_recognized_moves_with_the_scan() {
    let mut h = open_scan("moved_scan");
    recognize(&mut h, "This page (1)");
    // Where the scan, its patches and the text are, also if that is not on the page.
    let places = |h: &mut Ui| {
        let s = scene(h, 0);
        let pictures = s.pictures.iter().chain(&s.hidden_pictures).map(|p| (p.matrix.e, p.matrix.f));
        let text = s.runs.iter().chain(&s.hidden).map(|r| r.matrix_at(0.0)).map(|m| (m.e, m.f));
        pictures.chain(text).collect::<Vec<(f64, f64)>>()
    };
    let before = places(&mut h);
    assert!(scene(&mut h, 0).pictures.iter().any(|p| p.is_patch));
    // Far enough that some of it is off the page, and back again.
    for (dx, moved) in [(300.0, 300.0), (-300.0, 0.0)] {
        let page = scene(&mut h, 0);
        let pdf = &mut app(&mut h).open.as_mut().unwrap().pdf;
        rusticpdf::edit::transform(pdf, &page, &Selection::Picture(0), &Affine::translate(dx, 0.0)).unwrap();
        pdf.commit("Move");
        settle(&mut h);
        let now = places(&mut h);
        assert_eq!(now.len(), before.len());
        let is_moved = |a: &(f64, f64)| now.iter().any(|b| (b.0 - a.0 - moved).abs() < 0.1 && (b.1 - a.1).abs() < 0.1);
        assert!(before.iter().all(is_moved), "{before:?} {now:?}");
    }
}

#[test]
fn a_scan_keeps_its_background_if_something_is_behind_it() {
    let mut h = open_scan("behind");
    let pdf = &mut app(&mut h).open.as_mut().unwrap().pdf;
    let page = pdf.pages()[0];
    let contents = pdf.page_dict(page).get(b"Contents").unwrap().clone();
    let box_behind = lopdf::Stream::new(Default::default(), b"q 1 0 0 rg 100 100 200 200 re f Q\n".to_vec());
    let first = pdf.add(box_behind);
    let mut all = match contents {
        lopdf::Object::Array(all) => all,
        one => vec![one],
    };
    all.insert(0, first.into());
    let mut dict = pdf.page_dict(page).clone();
    dict.set("Contents", all);
    pdf.set(page, dict);
    pdf.commit("Box");
    settle(&mut h);
    remove_background(&mut h);
    recognize(&mut h, "This page (1)");
    let message = app(&mut h).message_text().unwrap().to_string();
    assert!(message.ends_with("The background had to stay."), "{message}");
    assert!(scene(&mut h, 0).pictures.iter().any(|p| p.matrix.det().abs() > 0.9 * 612.0 * 792.0));
}

#[test]
fn a_scan_is_read_next_to_text_on_the_same_page() {
    let mut h = open_scan("scan_and_text");
    let before = scene(&mut h, 0);
    let pdf = &mut app(&mut h).open.as_mut().unwrap().pdf;
    // As high as the title in the scan.
    let text = rusticpdf::edit::NewText::like(&before, (400.0, 50.0));
    rusticpdf::edit::add_text(pdf, &before, &text).unwrap();
    pdf.commit("Text");
    assert_eq!(lines(&mut h, 0), ["Text"]);
    recognize(&mut h, "This page (1)");
    assert_eq!(app(&mut h).message_text(), Some("Recognized the text of 1 page. Now it can be edited."));
    shot(&mut h, "recognized_next_to_text");
    let found = lines(&mut h, 0);
    assert!(found.iter().any(|l| l.contains("Quarterly report")));
    assert_eq!(found.iter().filter(|l| *l == "Text").count(), 1, "it is not read once more");
}

#[test]
fn a_click_on_unclear_text_of_a_scan_edits_it_and_not_the_picture() {
    let mut h = open_scan("unclear");
    let before = scene(&mut h, 0);
    let pdf = &mut app(&mut h).open.as_mut().unwrap().pdf;
    let unsure = Scan::of(pdf, &before).unwrap().read(&ENGINE, &Reader::load().unwrap()).unwrap();
    let page = TracedPage { unsure, ..TracedPage::default() };
    add_traced(pdf, &ENGINE.std_widths, &[(before.page, page)]).unwrap();
    pdf.commit("Unclear");
    settle(&mut h);
    let read = scene(&mut h, 0);
    assert!(read.lines.is_empty());
    let says = |l: &&Line| l.units.iter().map(|u| &u.text[..]).collect::<String>().contains("Quarterly report");
    let title = read.scanned_lines.iter().find(says).unwrap();
    let at = app(&mut h).screen_pos(read.page, quad_center(&title.quad())).unwrap();

    // The picture stays where it is.
    drag(&mut h, at, &[at + vec2(20.0, 5.0), at + vec2(40.0, 10.0)]);
    assert!(app(&mut h).selected.is_none() && scene(&mut h, 0).pictures[0].matrix == read.pictures[0].matrix);
    h.run_steps(20);
    click(&mut h, at);
    h.run_steps(2);
    assert_eq!(lines(&mut h, 0), ["Quarterly report"]);
    // Nothing changes unless something is typed.
    keys(&mut h, Key::Enter, 1);
    assert!(lines(&mut h, 0).is_empty());
    h.run_steps(20);
    double_click(&mut h, at);
    h.event(Event::Text("New".into()));
    h.run_steps(2);
    shot(&mut h, "unclear");
    keys(&mut h, Key::Enter, 1);
    let typed = lines(&mut h, 0);
    assert!(typed == ["New report"] || typed == ["Quarterly New"], "{typed:?}");
    // Beside the text, it is still the picture.
    let empty = app(&mut h).screen_pos(read.page, (306.0, 396.0)).unwrap();
    click(&mut h, empty);
    assert_eq!(app(&mut h).selected.as_ref().map(|s| s.sel.clone()), Some(Selection::Picture(0)));
}

#[test]
fn pages_with_nothing_but_text_are_not_read() {
    let mut h = open_texts("only_text", 0, &[(72.0, 700.0, 14.0, "Some words")]);
    recognize(&mut h, "This page (1)");
    assert_eq!(app(&mut h).message_text(), Some("This page already has text"));
}

// ---- saving with smaller pictures ----------------------------------------

/// Where the test below saves its file.
fn smaller_file() -> PathBuf {
    std::env::temp_dir().join(format!("rusticpdf-smaller-{}.pdf", std::process::id()))
}

#[test]
fn save_as_asks_how_small_the_pictures_should_be() {
    let mut h = start(Some("chrome.pdf"));
    app(&mut h).place_dialog = |_, _| Some(smaller_file());
    let page = scene(&mut h, 0);
    let pixel = |x: u32, y: u32| image::Rgb([(x / 5) as u8, (y / 5) as u8, (x * 7 + y * 13 + x * y % 31) as u8]);
    let mut photo = vec![];
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut photo, 90);
    encoder.encode_image(&image::RgbImage::from_fn(1200, 1200, pixel)).unwrap();
    let pdf = &mut app(&mut h).open.as_mut().unwrap().pdf;
    rusticpdf::edit::add_picture(pdf, &page, NewPicture::read(photo).unwrap(), (100.0, 400.0), (288.0, 288.0)).unwrap();
    pdf.commit("Picture");

    let save_as = |h: &mut Ui| {
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::S);
        h.run_steps(3);
    };
    save_as(&mut h);
    assert!(h.query_by_label("Pictures stay exactly as they are in the open file.").is_some());
    assert!(h.query_by_label_contains("In the open file: about").is_some());
    // The slider sets what is between the buttons for smaller pictures. Its handle is right below them.
    let rail = h.get_by_role(egui::accesskit::Role::Slider).rect();
    let end = rail.height() / 2.5;
    let at = |step: f32| Pos2::new(rail.left() + end + step / 40.0 * (rail.width() - 2.0 * end), rail.center().y);
    for (name, step) in [("Highest", 0.0), ("Medium", 20.0), ("Small", 40.0)] {
        assert!((h.get_by_label(name).rect().center().x - at(step).x).abs() < 1.0, "{name}");
    }
    assert!(h.get_by_label("Original").rect().right() < rail.left());
    click(&mut h, at(0.0));
    h.run_steps(3);
    assert!(h.query_by_label("Good for printing: at most 220 dpi, quality 85 %.").is_some());
    click_button(&mut h, "Original");
    assert!(h.query_by_label("Pictures stay exactly as they are in the open file.").is_some());
    click_button(&mut h, "Small");
    h.run_steps(3);
    assert!(h.query_by_label_contains("at most 100 dpi, quality 50 %").is_some());
    drag(&mut h, at(40.0), &[at(20.0), at(10.0)]);
    h.run_steps(3);
    assert!(h.query_by_label("Good for reading on a screen: at most 185 dpi, quality 78 %.").is_some());
    shot(&mut h, "save_as");
    // Nothing is saved yet.
    click_button(&mut h, "Cancel");
    settle(&mut h);
    assert!(!smaller_file().exists());

    save_as(&mut h);
    click_button(&mut h, "Small");
    h.run_steps(2);
    click_button(&mut h, "Choose place…");
    settle(&mut h);
    let message = app(&mut h).message_text().unwrap_or_default().to_string();
    assert!(message.contains("with smaller pictures: ") && message.contains(" instead of "), "{message}");
    assert!(!dirty(&mut h));
    let saved = Pdf::open_path(&smaller_file(), &ENGINE).unwrap();
    let is_small = |o: &lopdf::Object| o.as_stream().is_ok_and(|s| s.dict.get(b"Width").is_ok_and(|w| w.as_i64().is_ok_and(|w| w == 400)));
    assert!(saved.doc.objects.values().any(is_small));

    // The next time, it is a new decision.
    save_as(&mut h);
    assert!(h.query_by_label("Pictures stay exactly as they are in the open file.").is_some());
    std::fs::remove_file(smaller_file()).unwrap();
}

// ---- turning pages -------------------------------------------------------

#[test]
fn pages_are_turned() {
    let (mut h, ids) = open_blank("rotate", &[(595, 842), (595, 842), (595, 842)]);
    let turned = |h: &mut Ui| {
        let pdf = &app(h).open.as_ref().unwrap().pdf;
        ids.iter().map(|p| pdf.page_box(*p).rotate).collect::<Vec<_>>()
    };
    let at = thumb(&mut h, 2);
    right_click(&mut h, at);
    click_button(&mut h, "Rotate page right");
    settle(&mut h);
    assert_eq!(turned(&mut h), [0, 90, 0]);
    // Several pages at once.
    let (first, last) = (thumb(&mut h, 1), thumb(&mut h, 3));
    click(&mut h, first);
    click_with(&mut h, last, Modifiers::SHIFT);
    right_click(&mut h, first);
    assert!(h.query_by_label("Rotate all pages left").is_none(), "all are selected");
    click_button(&mut h, "Rotate 3 pages left");
    settle(&mut h);
    shot(&mut h, "rotated");
    assert_eq!(turned(&mut h), [270, 0, 270]);
    app(&mut h).undo();
    assert_eq!(turned(&mut h), [0, 90, 0]);
    // All of them, although only one is selected.
    settle(&mut h);
    let first = thumb(&mut h, 1);
    click(&mut h, first);
    right_click(&mut h, first);
    shot(&mut h, "rotate_all_menu");
    click_button(&mut h, "Rotate all pages right");
    settle(&mut h);
    assert_eq!(turned(&mut h), [90, 180, 90]);
    app(&mut h).undo();
    assert_eq!(turned(&mut h), [0, 90, 0], "one undo step");
    app(&mut h).undo();
    assert_eq!(turned(&mut h), [0, 0, 0]);
    // With the keyboard, it is the page in view.
    let middle = app(&mut h).page_area().center();
    click(&mut h, middle);
    h.key_press_modifiers(Modifiers::COMMAND, Key::R);
    settle(&mut h);
    let current = app(&mut h).current_index();
    assert_eq!(turned(&mut h)[current], 90);
    assert_eq!(turned(&mut h).iter().sum::<i64>(), 90);
}

#[test]
fn a_right_click_anywhere_on_a_page_can_turn_it() {
    let mut h = open_paragraph("rotate_menu", 0, &PARAGRAPH);
    let turned = |h: &mut Ui| scene(h, 0).page_box.rotate;
    let empty = word(&mut h, "Another") + vec2(100.0, 200.0);
    right_click(&mut h, empty);
    shot(&mut h, "rotate_menu");
    click_button(&mut h, "Rotate page right");
    settle(&mut h);
    assert_eq!(turned(&mut h), 90);
    assert!(h.query_by_label("Rotate page right").is_none(), "the menu is closed");
    app(&mut h).undo();
    settle(&mut h);
    // On text, too. What was typed stays.
    cursor_before(&mut h, "few");
    type_slowly(&mut h, "very ");
    let few = word(&mut h, "few");
    right_click(&mut h, few);
    click_button(&mut h, "Rotate page left");
    settle(&mut h);
    assert_eq!(turned(&mut h), 270);
    assert!(trimmed(&mut h).iter().any(|l| l.starts_with("This paragraph has a very few")));
}

// ---- marking text --------------------------------------------------------

#[test]
fn text_is_highlighted_and_struck_through() {
    let mut h = open_texts("marks", 0, &[(72.0, 700.0, 14.0, "Marked words"), (72.0, 600.0, 14.0, "Plain words")]);
    let at = word(&mut h, "Marked words");
    click(&mut h, at);
    assert!(h.query_by_label("Remove").is_none() && h.query_by_label("Remove strike").is_none());
    click_button(&mut h, "Highlight in yellow");
    settle(&mut h);
    assert!(h.query_by_label("Remove").is_some() && h.query_by_label("Remove strike").is_none());
    click_button(&mut h, "Strike through");
    settle(&mut h);
    shot(&mut h, "marks");
    let marked = scene(&mut h, 0);
    assert_eq!(marked.drawings.len(), 2);
    let quad = marked.quad(&Selection::Text { line: 0, units: 0..marked.lines[0].units.len() });
    for d in &marked.drawings {
        assert!((d.area.x0 - quad[0].0).abs() < 0.4 && (d.area.x1 - quad[1].0).abs() < 0.4, "as wide as the text");
        assert!(d.area.y0 > quad[0].1 - 0.4 && d.area.y1 < quad[3].1 + 0.4);
    }
    // A click still finds the text, and it can be edited.
    keys(&mut h, Key::Escape, 1);
    click(&mut h, at);
    assert_eq!(selected_text(&mut h), ["Marked words"]);
    // The other text has no marks.
    let other = word(&mut h, "Plain words");
    click(&mut h, other);
    assert!(h.query_by_label("Remove").is_none() && h.query_by_label("Remove strike").is_none());
    click(&mut h, at);
    // Each kind is removed on its own.
    click_button(&mut h, "Remove strike");
    settle(&mut h);
    assert_eq!(scene(&mut h, 0).drawings.len(), 1);
    assert!(h.query_by_label("Strike through").is_some());
    click_button(&mut h, "Remove");
    settle(&mut h);
    assert!(scene(&mut h, 0).drawings.is_empty());
    app(&mut h).undo();
    app(&mut h).undo();
    assert_eq!(scene(&mut h, 0).drawings.len(), 2);
}

#[test]
fn marks_are_replaced_and_removed_while_typing() {
    let mut h = open_texts("unmark", 0, &[(72.0, 700.0, 14.0, "Marked words")]);
    let at = word(&mut h, "Marked words");
    click(&mut h, at);
    click_button(&mut h, "Highlight in yellow");
    settle(&mut h);
    click_button(&mut h, "Highlight in pink");
    settle(&mut h);
    let marked = scene(&mut h, 0);
    assert_eq!(marked.drawings.len(), 1, "the colors do not mix");
    let color = marked.drawings[0].paint.as_ref().unwrap().fill.unwrap();
    assert!(color[2] > 0.8, "{color:?}");
    click_twice(&mut h, at);
    h.event(Event::Text("!".into()));
    h.run_steps(3);
    click_button(&mut h, "Remove");
    settle(&mut h);
    assert!(scene(&mut h, 0).text(0, 0..13).contains('!'), "what was typed stays");
    assert!(scene(&mut h, 0).drawings.is_empty());
}

#[test]
fn marked_letters_stay_marked_after_striking_them_through() {
    let mut h = open_texts("strike", 0, &[(72.0, 700.0, 14.0, "Marked words")]);
    let at = word(&mut h, "words");
    double_click(&mut h, at);
    click_button(&mut h, "Strike through");
    let struck = scene(&mut h, 0);
    assert_eq!(struck.drawings.len(), 1);
    assert!(struck.drawings[0].area.x0 > 100.0, "only the second word");
    shot(&mut h, "strike_typing");
    // The same button takes it off the same word again.
    click_button(&mut h, "Remove strike");
    assert!(scene(&mut h, 0).drawings.is_empty());
    click_button(&mut h, "Strike through");
    assert_eq!(scene(&mut h, 0).drawings.len(), 1);
    // Nothing was typed since, so this is about the line.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert!(scene(&mut h, 0).drawings.is_empty());
    // The word is still marked: typing replaces it. Without a pause, the click on
    // the button would make this a triple click.
    h.run_steps(20);
    double_click(&mut h, at);
    click_button(&mut h, "Strike through");
    h.event(Event::Text("lines".into()));
    h.run_steps(3);
    assert_eq!(lines(&mut h, 0)[0].trim_end(), "Marked lines");
}

// ---- drawing shapes ------------------------------------------------------

#[test]
fn lines_arrows_and_boxes_are_drawn() {
    for rotate in [0, 90] {
        let mut h = open_texts("draw", rotate, &[(72.0, 700.0, 14.0, "Some text")]);
        let (from, to) = (on_page(&mut h, 0, 200.0, 250.0), on_page(&mut h, 0, 320.0, 290.0));
        for (i, name) in ["Line", "Arrow", "Box"].into_iter().enumerate() {
            click_button(&mut h, "Add");
            click_button(&mut h, name);
            let down = vec2(0.0, 80.0) * i as f32;
            drag(&mut h, from + down, &[from + down + vec2(20.0, 10.0), to + down]);
            settle(&mut h);
            let s = scene(&mut h, 0);
            assert_eq!(s.drawings.len(), i + 1, "{name}: all of it is one shape");
            let selected = app(&mut h).selected.clone().expect("the new shape is selected");
            assert_eq!(selected.sel, Selection::Drawing(vec![i]));
            // Where the mouse was. The head of an arrow goes a little further.
            let middle = app(&mut h).screen_pos(s.page, s.center(&selected.sel)).unwrap();
            assert!((middle - (from + (to - from) / 2.0 + down)).length() < 6.0, "{name} {rotate}: {middle:?}");
        }
        shot(&mut h, &format!("draw_{rotate}"));
        // The next drag does not draw any more.
        keys(&mut h, Key::Escape, 1);
        drag(&mut h, from - vec2(0.0, 60.0), &[to - vec2(0.0, 60.0)]);
        assert_eq!(scene(&mut h, 0).drawings.len(), 3);
        app(&mut h).undo();
        assert_eq!(scene(&mut h, 0).drawings.len(), 2);
    }
}

#[test]
fn drawing_is_cancelled_with_esc() {
    let mut h = open_texts("draw_esc", 0, &[(72.0, 700.0, 14.0, "Some text")]);
    let from = on_page(&mut h, 0, 200.0, 300.0);
    click_button(&mut h, "Add");
    click_button(&mut h, "Line");
    // A click without dragging draws nothing.
    click(&mut h, from);
    keys(&mut h, Key::Escape, 1);
    drag(&mut h, from, &[from + vec2(50.0, 50.0)]);
    assert!(scene(&mut h, 0).drawings.is_empty() && !dirty(&mut h));
    // Shift keeps the line level.
    click_button(&mut h, "Add");
    click_button(&mut h, "Line");
    drag_with(&mut h, from, &[from + vec2(90.0, 9.0)], Modifiers::SHIFT);
    let s = scene(&mut h, 0);
    let area = s.drawings[0].area;
    assert!(area.y1 - area.y0 < 2.0, "{area:?}");
}

// ---- forms ---------------------------------------------------------------

/// A page with two text fields, a box to tick, two boxes of which only one can
/// be on, and a list to choose from.
fn open_form<'a>(name: &str) -> Ui<'a> {
    use lopdf::{Document, Object, ObjectId, Stream, dictionary};
    let mut doc = Document::with_version("1.7");
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let tree = doc.new_object_id();
    let widget = |rect: [i32; 4]| {
        dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "F" => 4, "Rect" => rect.map(Object::from).to_vec(),
            "MK" => dictionary! { "BC" => vec![Object::from(0.4)] },
        }
    };
    let mut add = |rect: [i32; 4], name: Option<&str>, kind: Option<&str>, more: Vec<(&str, Object)>| -> ObjectId {
        let mut field = widget(rect);
        if let Some(name) = name {
            field.set("T", Object::string_literal(name));
        }
        if let Some(kind) = kind {
            field.set("FT", kind);
        }
        more.into_iter().for_each(|(k, v)| field.set(k, v));
        doc.add_object(field)
    };
    let text = add([72, 700, 300, 722], Some("name"), Some("Tx"), vec![]);
    let notes = add([72, 600, 300, 680], Some("notes"), Some("Tx"), vec![("Ff", (1 << 12).into())]);
    let tick = add([72, 560, 88, 576], Some("agree"), Some("Btn"), vec![]);
    let colors = ["Red", "Green", "Blue"].map(Object::string_literal).to_vec();
    let list = add([72, 500, 200, 520], Some("color"), Some("Ch"), vec![("Ff", (1 << 17).into()), ("Opt", colors.into())]);
    let kids = [72, 100].map(|x| add([x, 530, x + 16, 546], None, None, vec![]));
    let group = doc.add_object(dictionary! {
        "FT" => "Btn", "T" => Object::string_literal("size"), "Ff" => (1 << 15) | (1 << 14),
        "Kids" => kids.map(Object::from).to_vec(),
    });
    for (kid, state) in kids.into_iter().zip(["S", "L"]) {
        let look = dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 16.into(), 16.into()],
        };
        let look = doc.add_object(Stream::new(look, b"0 g 4 4 8 8 re f".to_vec()));
        let kid = doc.get_object_mut(kid).unwrap().as_dict_mut().unwrap();
        kid.set("Parent", group);
        kid.set("AS", "Off");
        kid.set("AP", dictionary! { "N" => dictionary! { state => look } });
    }
    let content = doc.add_object(Stream::new(Default::default(), text_at_top().into_bytes()));
    let all: Vec<Object> = [text, notes, tick, list, kids[0], kids[1]].map(Object::from).to_vec();
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => tree, "Contents" => content, "Annots" => all,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    doc.objects.insert(tree, dictionary! { "Type" => "Pages", "Count" => 1, "Kids" => vec![page.into()] }.into());
    let form = dictionary! {
        "Fields" => [text, notes, tick, list, group].map(Object::from).to_vec(),
        "DA" => Object::string_literal("/Helv 0 Tf 0 0 0.5 rg"),
        "DR" => dictionary! { "Font" => dictionary! { "Helv" => font } },
    };
    let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree, "AcroForm" => form });
    doc.trailer.set("Root", root);
    let path = std::env::temp_dir().join(format!("rusticpdf-{name}-{}.pdf", std::process::id()));
    doc.save(&path).unwrap();
    open_page(path)
}

fn text_at_top() -> String {
    text(72.0, 760.0, "A form to fill in")
}

/// The fields of the first page, as they are after saving the file.
fn saved_fields(h: &mut Ui) -> Vec<(String, rusticpdf::form::Kind)> {
    let bytes = app(h).open.as_ref().unwrap().pdf.to_bytes().unwrap();
    let pdf = Pdf::open(&bytes, &ENGINE).unwrap();
    rusticpdf::form::fields(&pdf, pdf.pages()[0]).into_iter().map(|f| (f.name, f.kind)).collect()
}

/// How many dark points there are in a part of the first page, in page points.
fn dark_points(h: &mut Ui, [x0, y0, x1, y1]: [usize; 4]) -> usize {
    let pdf = &app(h).open.as_ref().unwrap().pdf;
    let bytes = pdf.single_page(pdf.pages()[0]);
    let view = View { page_px: [595.0, 842.0], origin: [0.0; 2], size: [595, 842] };
    let image = ENGINE.run(move |p| p.render(&bytes, 0, view)).unwrap();
    let is_dark = |x: usize, y: usize| image.rgba[(y * 595 + x) * 4..][..3].iter().map(|v| *v as u32).sum::<u32>() < 500;
    (842 - y1..842 - y0).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|(x, y)| is_dark(*x, *y)).count()
}

#[test]
fn a_form_is_filled_in() {
    use rusticpdf::form::Kind;
    let mut h = open_form("form");
    shot(&mut h, "form_empty");
    let name = at(&mut h, 150.0, 711.0);
    click(&mut h, name);
    h.event(Event::Text("Jürgen Ω".into()));
    h.run_steps(2);
    shot(&mut h, "form_typing");
    // On to the next field, where Enter starts a new line.
    keys(&mut h, Key::Tab, 1);
    h.event(Event::Text("One".into()));
    keys(&mut h, Key::Enter, 1);
    h.event(Event::Text("two words".into()));
    h.run_steps(2);
    for (x, y) in [(80.0, 568.0), (80.0, 538.0), (108.0, 538.0)] {
        let pos = at(&mut h, x, y);
        click(&mut h, pos);
    }
    let list = at(&mut h, 120.0, 510.0);
    click(&mut h, list);
    h.run_steps(2);
    shot(&mut h, "form_list");
    click_button(&mut h, "Green");
    settle(&mut h);
    shot(&mut h, "form_filled");

    let fields = saved_fields(&mut h);
    let value = |name: &str| {
        let found = fields.iter().filter(|(n, _)| n == name).map(|(_, kind)| match kind {
            Kind::Text { value, .. } | Kind::Choice { value, .. } => value.clone(),
            Kind::Tick { is_on, .. } => is_on.to_string(),
        });
        found.collect::<Vec<_>>()
    };
    assert_eq!(value("name"), ["Jürgen Ω"]);
    assert_eq!(value("notes"), ["One\ntwo words"]);
    assert_eq!(value("agree"), ["true"]);
    assert_eq!(value("size"), ["false", "true"], "only one can be on");
    assert_eq!(value("color"), ["Green"]);
    // Everything can be seen, inside of the border.
    for (field, area) in [
        ("name", [75, 703, 297, 719]),
        ("notes", [75, 640, 297, 677]),
        ("agree", [75, 563, 85, 573]),
        ("size", [103, 533, 113, 543]),
        ("color", [75, 503, 197, 517]),
    ] {
        assert!(dark_points(&mut h, area) > 12, "{field} is empty");
    }
    assert_eq!(dark_points(&mut h, [75, 533, 85, 543]), 0, "the other one is off");

    // Every field is a step of its own.
    app(&mut h).undo();
    app(&mut h).undo();
    settle(&mut h);
    assert_eq!(dark_points(&mut h, [75, 503, 197, 517]), 0);
    assert!(dark_points(&mut h, [75, 533, 85, 543]) > 12);
}

#[test]
fn esc_discards_what_was_typed_into_a_field() {
    let mut h = open_form("form_esc");
    let name = at(&mut h, 150.0, 711.0);
    click(&mut h, name);
    h.event(Event::Text("Wrong".into()));
    h.run_steps(2);
    keys(&mut h, Key::Escape, 1);
    settle(&mut h);
    assert!(!dirty(&mut h));
    // A click on the text of the page finishes a field, and selects as always.
    click(&mut h, name);
    h.event(Event::Text("Right".into()));
    h.run_steps(2);
    let title = word(&mut h, "A form to fill in");
    click(&mut h, title);
    settle(&mut h);
    assert!(dirty(&mut h));
    assert_eq!(selected_text(&mut h), ["A form to fill in"]);
    assert_eq!(dark_points(&mut h, [200, 703, 297, 719]), 0);
    assert!(dark_points(&mut h, [75, 703, 140, 719]) > 12);
}

// ---- selecting an area ---------------------------------------------------

/// A page with two texts, a picture and a box close to each other and one more text,
/// and an empty page.
fn open_mixed<'a>(name: &str) -> Ui<'a> {
    let first = text(72.0, 700.0, "Heading")
        + "q 100 0 0 50 72 600 cm /Im Do Q\nq 1 0 0 rg 200 600 60 40 re f Q\n"
        + &text(72.0, 560.0, "Caption below")
        + &text(72.0, 200.0, "Far away");
    open_pages(name, 0, &[first, String::new()], None)
}

/// Hold Shift and drag, in points from the top left corner of the first page.
fn mark_area(h: &mut Ui, from: (f64, f64), to: (f64, f64)) -> Selection {
    let (from, to) = (on_page(h, 0, from.0, from.1), on_page(h, 0, to.0, to.1));
    drag_with(h, from, &[from + (to - from) / 2.0, to], Modifiers::SHIFT);
    app(h).selected.clone().expect("nothing selected").sel
}

/// How many pictures and shapes there are on a page.
fn others(h: &mut Ui, page: usize) -> (usize, usize) {
    let s = scene(h, page);
    (s.pictures.len(), s.drawings.len())
}

#[test]
fn everything_in_an_area_is_copied_to_another_page() {
    let mut h = open_mixed("area_copy");
    let sel = mark_area(&mut h, (60.0, 120.0), (400.0, 300.0));
    shot(&mut h, "area");
    let Selection::Group(group) = sel else { panic!("{sel:?}") };
    assert_eq!((&group.pictures[..], &group.drawings[..]), (&[0][..], &[0][..]));
    assert_eq!(selected_text(&mut h), ["Heading", "Caption below"]);
    assert!(!dirty(&mut h));
    let copied = copy(&mut h, false).unwrap();
    assert_eq!(copied, "Heading\nCaption below");

    for _ in 0..30 {
        wheel(&mut h, -100.0);
    }
    settle(&mut h);
    let at = on_page(&mut h, 1, 100.0, 400.0);
    h.event(Event::PointerMoved(at));
    h.step();
    h.event(Event::Paste(copied.clone()));
    h.run_steps(4);
    shot(&mut h, "area_pasted");
    assert_eq!(lines(&mut h, 1), ["Heading", "Caption below"]);
    assert_eq!(others(&mut h, 1), (1, 1));
    assert!(matches!(app(&mut h).selected.clone().unwrap().sel, Selection::Group(_)));
    app(&mut h).undo();
    assert!(!dirty(&mut h), "one undo step");

    // To match the page, only the text is pasted.
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    h.step();
    h.event(Event::Paste(copied));
    h.run_steps(4);
    keys(&mut h, Key::Enter, 1);
    assert!(!lines(&mut h, 1).is_empty());
    assert_eq!(others(&mut h, 1), (0, 0));
}

#[test]
fn an_area_without_text_is_pasted_as_what_it_was() {
    let mut h = open_mixed("area_picture");
    mark_area(&mut h, (60.0, 205.0), (400.0, 235.0));
    assert_eq!(copy(&mut h, false), None);
    let image = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyImage(image) => Some(image.clone()),
        _ => None,
    });
    let image = image.expect("nothing was copied");
    let at = on_page(&mut h, 0, 300.0, 450.0);
    h.event(Event::PointerMoved(at));
    h.step();
    h.event(Event::PasteImage(Arc::new(image)));
    settle(&mut h);
    assert_eq!(others(&mut h, 0), (2, 2));
}

#[test]
fn everything_in_an_area_is_deleted_and_moved_together() {
    let mut h = open_mixed("area_change");
    mark_area(&mut h, (400.0, 300.0), (60.0, 120.0));
    keys(&mut h, Key::Delete, 1);
    assert_eq!((lines(&mut h, 0), others(&mut h, 0)), (vec!["Far away".to_string()], (0, 0)));
    app(&mut h).undo();
    assert!(!dirty(&mut h), "one undo step");

    mark_area(&mut h, (60.0, 120.0), (400.0, 300.0));
    // A hand shows that it can be dragged, also where there is nothing between its parts.
    for (x, y, icon) in [(230.0, 170.0, egui::CursorIcon::Grab), (400.0, 450.0, egui::CursorIcon::Default)] {
        let at = on_page(&mut h, 0, x, y);
        h.event(Event::PointerMoved(at));
        h.step();
        assert_eq!(h.output().platform_output.cursor_icon, icon, "{x} {y}");
    }
    keys(&mut h, Key::ArrowRight, 3);
    settle(&mut h);
    let s = scene(&mut h, 0);
    assert!(near(s.lines[0].frame.e, 75.0) && near(s.pictures[0].matrix.e, 75.0), "{:?}", s.pictures[0].matrix);
    assert!(near(s.drawings[0].paint.as_ref().unwrap().extent.x0, 203.0));
    // A single thing is selected like with a click.
    let sel = mark_area(&mut h, (190.0, 210.0), (300.0, 230.0));
    assert_eq!(sel, Selection::Drawing(vec![0]));
}

// ---- blacking out --------------------------------------------------------

#[test]
fn several_places_are_blacked_out() {
    let mut h = open_texts("black_out", 90, &[(72.0, 700.0, 14.0, "First secret"), (72.0, 600.0, 14.0, "Second secret"), (72.0, 500.0, 14.0, "Public")]);
    click_button(&mut h, "Add");
    click_button(&mut h, "Black out");
    for y in [700.0, 600.0] {
        let (from, to) = (at(&mut h, 65.0, y - 8.0), at(&mut h, 200.0, y + 16.0));
        drag(&mut h, from, &[from + (to - from) / 2.0, to]);
        settle(&mut h);
    }
    shot(&mut h, "black_out");
    assert_eq!(lines(&mut h, 0), ["Public"]);
    // Esc ends it, and the rest of the page can still be edited.
    keys(&mut h, Key::Escape, 1);
    let public = word(&mut h, "Public");
    click(&mut h, public);
    assert_eq!(selected_text(&mut h), ["Public"]);
    app(&mut h).undo();
    assert_eq!(lines(&mut h, 0).len(), 2);
}

// ---- links ---------------------------------------------------------------

/// Click with some keys held down. Returns the address that this opens.
fn click_address(h: &mut Ui, pos: Pos2, modifiers: Modifiers) -> Option<String> {
    h.event(Event::PointerMoved(pos));
    h.event(Event::ModifiersChanged(modifiers));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers });
    }
    // One frame for each event, so the output is the one of the click.
    h.step();
    let address = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::OpenUrl(o) => Some(o.url.clone()),
        _ => None,
    });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(20);
    address
}

#[test]
fn a_link_opens_with_a_key_while_editing() {
    let content = text(72.0, 700.0, "See our website") + &text(72.0, 600.0, "Other text");
    let mut h = open_pages("link", 0, &[content], Some([70, 695, 170, 715]));
    let (on_link, beside) = (word(&mut h, "See"), word(&mut h, "Other"));
    for modifiers in [Modifiers::COMMAND, Modifiers::CTRL] {
        assert_eq!(click_address(&mut h, on_link, modifiers).as_deref(), Some("https://example.com"));
        assert!(app(&mut h).selected.is_none(), "the click is only for the link");
        assert_eq!(click_address(&mut h, beside, modifiers), None);
        keys(&mut h, Key::Escape, 1);
    }
    // Without a key, it is for the text.
    assert_eq!(click_address(&mut h, on_link, Modifiers::NONE), None);
    assert_eq!(selected_text(&mut h), ["See our website"]);
}

#[test]
fn a_written_address_works_like_a_link() {
    // The first one is a link, too, which leads somewhere else.
    let content = text(72.0, 700.0, "www.example.org") + &text(72.0, 600.0, "Ask jane@example.org.");
    let mut h = open_pages("written_link", 0, &[content], Some([70, 695, 170, 715]));
    let (link, ask, mail) = (word(&mut h, "www"), word(&mut h, "Ask"), word(&mut h, "jane"));
    assert_eq!(click_address(&mut h, link, Modifiers::COMMAND).as_deref(), Some("https://example.com"));
    assert_eq!(click_address(&mut h, mail, Modifiers::COMMAND).as_deref(), Some("mailto:jane@example.org"));
    assert_eq!(click_address(&mut h, ask, Modifiers::COMMAND), None);
    keys(&mut h, Key::Escape, 1);
    assert_eq!(click_address(&mut h, mail, Modifiers::NONE), None);
    // The search has each of them once.
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run_steps(3);
    click_button(&mut h, "Only links");
    settle(&mut h);
    assert!(h.query_by_label("1 of 2").is_some());
    assert!(h.query_by_label("mailto:jane@example.org").is_some());
    assert!(!dirty(&mut h));
}

/// Choose "Link…" in the menu "Add".
fn add_link(h: &mut Ui) {
    click_button(h, "Add");
    click_button(h, "Link…");
    settle(h);
}

fn enter(h: &mut Ui, text: &str) {
    h.event(Event::Text(text.into()));
    h.run_steps(2);
    keys(h, Key::Enter, 1);
    settle(h);
}

#[test]
fn selected_text_becomes_a_link() {
    let content = text(72.0, 700.0, "See our website");
    let mut h = open_pages("add_link", 0, &[content.clone(), content], None);
    let see = word(&mut h, "See");
    click(&mut h, see);
    add_link(&mut h);
    shot(&mut h, "link_window");
    enter(&mut h, "example.org");
    assert_eq!(click_address(&mut h, see, Modifiers::COMMAND).as_deref(), Some("https://example.org"));

    // The text is still selected, so this is about the same link.
    add_link(&mut h);
    click_button(&mut h, "Page in this file");
    // There is no such page, so the window stays open.
    enter(&mut h, "3");
    assert!(h.query_by_label("Change link").is_some());
    enter(&mut h, "2");
    assert!(h.query_by_label("Change link").is_none());
    assert_eq!(click_address(&mut h, see, Modifiers::COMMAND), None);
    settle(&mut h);
    assert_eq!(app(&mut h).current_index(), 1);

    add_link(&mut h);
    click_button(&mut h, "Remove link");
    let pdf = &app(&mut h).open.as_ref().unwrap().pdf;
    assert!(!pdf.page_dict(pdf.pages()[0]).has(b"Annots"));
    assert_eq!(pdf.history().count(), 3);
}

#[test]
fn an_area_becomes_a_link_and_a_click_changes_it() {
    let mut h = open_texts("draw_link", 90, &[(72.0, 700.0, 14.0, "First")]);
    add_link(&mut h);
    let (from, to) = (at(&mut h, 200.0, 400.0), at(&mut h, 300.0, 430.0));
    let middle = from + (to - from) / 2.0;
    drag(&mut h, from, &[middle, to]);
    settle(&mut h);
    enter(&mut h, "jane@example.org");
    assert_eq!(click_address(&mut h, middle, Modifiers::COMMAND).as_deref(), Some("mailto:jane@example.org"));

    keys(&mut h, Key::Escape, 1);
    add_link(&mut h);
    shot(&mut h, "links");
    click(&mut h, middle);
    settle(&mut h);
    click_button(&mut h, "Remove link");
    assert_eq!(click_address(&mut h, middle, Modifiers::COMMAND), None);
}

// ---- reading -------------------------------------------------------------

#[test]
fn reading_marks_text_and_changes_nothing() {
    let content = text(72.0, 700.0, "See our website") + &text(72.0, 600.0, "Other text");
    let mut h = open_pages("read", 0, &[content.clone(), content], Some([70, 695, 170, 715]));
    click_button(&mut h, "Read");
    settle(&mut h);
    assert!(h.query_by_label("Nothing selected").is_none(), "more room for the pages");
    assert!(h.query_by_label("Add").is_none() && h.query_by_label("OCR").is_none());

    // Dragging marks text, even if that begins on a link. Only a click opens it.
    let left = vec2(-1.0, 0.0);
    let (from, to) = (word(&mut h, "See") + left, word(&mut h, "website") + left);
    drag(&mut h, from, &[from + (to - from) / 2.0, to]);
    assert_eq!(copy(&mut h, false).as_deref(), Some("See our"));
    h.run_steps(40);
    assert_eq!(click_address(&mut h, from, Modifiers::NONE).as_deref(), Some("https://example.com"));
    h.run_steps(40);
    let other = word(&mut h, "Other");
    double_click(&mut h, other);
    assert_eq!(copy(&mut h, false).as_deref(), Some("Other"));
    keys(&mut h, Key::Escape, 1);
    assert_eq!(copy(&mut h, false), None);

    // Neither the text nor the pages can be deleted or moved.
    keys(&mut h, Key::Delete, 1);
    let first = thumb(&mut h, 1);
    click(&mut h, first);
    keys(&mut h, Key::Delete, 1);
    assert_eq!(page_count(&mut h), 2);
    let app = app(&mut h);
    assert!(app.selected.is_none() && !app.open.as_ref().unwrap().pdf.is_dirty());
}

#[test]
fn the_mode_is_remembered() {
    let path = std::env::temp_dir().join(format!("rusticpdf-mode-{}/settings.txt", std::process::id()));
    let open = || start_with(Some("chrome.pdf"), || Settings::load_from(path.clone()));
    for reads in [true, false] {
        let mut h = open();
        h.key_press_modifiers(Modifiers::COMMAND, Key::E);
        settle(&mut h);
        assert_eq!(Settings::load_from(path.clone()).read_mode, reads);
        assert_eq!(open().query_by_label("Nothing selected").is_none(), reads);
    }
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
