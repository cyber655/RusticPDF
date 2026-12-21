//! Drives the real interface: clicks, drags, typing and dropped files.
//! Set `SHOTS=<dir>` to save screenshots.

use egui_kittest::{Harness, kittest::Queryable};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, Vec2, vec2};
use pdf_editor::app::{App, Settings};
use pdf_editor::document::Pdf;
use pdf_editor::pdfium::Engine;
use pdf_editor::scene::{Granularity, Scene, Selection};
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

fn start_with<'a>(file: Option<&str>, settings: impl Fn() -> Settings + 'a) -> Ui<'a> {
    let file = file.map(fixture);
    let mut h = Harness::builder().with_size([1240.0, 860.0]).with_pixels_per_point(2.0).with_step_dt(1.0 / 60.0).wgpu().build_ui_state(
        move |ui, app: &mut Option<App>| {
            let app = app.get_or_insert_with(|| {
                let mut a = App::new(ui.ctx(), ENGINE.clone(), settings());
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

fn drag(h: &mut Ui, from: Pos2, path: &[Pos2]) {
    h.event(Event::PointerMoved(from));
    h.step();
    button(h, from, true, Modifiers::NONE);
    for p in path {
        h.event(Event::PointerMoved(*p));
        h.step();
    }
    button(h, *path.last().unwrap(), false, Modifiers::NONE);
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
    click(&mut h, Pos2::new(90.0, 140.0));
    let p = word(&mut h, "standard");
    double_click(&mut h, p);
    keys(&mut h, Key::Backspace, 1);
    keys(&mut h, Key::Escape, 2);
    keys(&mut h, Key::Backspace, 2);
    keys(&mut h, Key::Delete, 2);
    assert_eq!(pages(&mut h), 2);
    click(&mut h, Pos2::new(90.0, 140.0));
    keys(&mut h, Key::Delete, 1);
    assert_eq!(pages(&mut h), 1);
}

#[test]
fn cursor_goes_where_the_mouse_clicks() {
    let mut h = start(Some("chrome.pdf"));
    let first = |h: &mut Ui| lines(h, 0)[0].clone();
    // The left half of the "r" is closest to the position in front of it.
    let p = word(&mut h, "report") - vec2(3.0, 0.0);
    double_click(&mut h, p);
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
    for (y, at) in [(60.0, 0), (330.0, 1), (700.0, 2)] {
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
    let path: Vec<Pos2> = (0..12).map(|i| Pos2::new(90.0, 150.0 + i as f32 * 45.0)).collect();
    drag(&mut h, Pos2::new(90.0, 140.0), &path);
    let new = app(&mut h).open.as_ref().unwrap().pdf.pages().to_vec();
    assert_eq!(new, [old[1], old[0]]);
    h.key_press(Key::Delete);
    h.run_steps(3);
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), [old[1]]);
}

#[test]
fn edits_survive_saving_from_the_app() {
    let path = std::env::temp_dir().join(format!("pdf-editor-ui-{}.pdf", std::process::id()));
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
    app(&mut h).request_open(fixture("forms_and_clips.pdf"));
    h.run_steps(3);
    shot(&mut h, "7_unsaved");
    assert_eq!(app(&mut h).open.as_ref().unwrap().path, fixture("chrome.pdf"));
    h.get_by_label("Don't save").click();
    h.run_steps(3);
    assert_eq!(app(&mut h).open.as_ref().unwrap().path, fixture("forms_and_clips.pdf"));
}

/// During a change the page may temporarily have fewer lines than before.
#[test]
fn text_can_be_pushed_off_the_page() {
    let mut h = start(Some("chrome.pdf"));
    let p = word(&mut h, "Serif");
    click(&mut h, p);
    let before = lines(&mut h, 0).len();
    app(&mut h).apply("Move", pdf_editor::geom::Affine::translate(0.0, 5000.0));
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
    let path = std::env::temp_dir().join(format!("pdf-editor-settings-{}/settings.txt", std::process::id()));
    let open = || start_with(Some("chrome.pdf"), || Settings::load_from(path.clone()));
    let mut h = open();
    assert!(h.query_by_label("Nothing selected").is_some(), "open unless the user closed it");
    let at = h.get_by_label("»").rect().center();
    click(&mut h, at);
    h.run_steps(3);
    assert!(h.query_by_label("Nothing selected").is_none());
    shot(&mut h, "9_panel_closed");

    let mut h = open();
    assert!(h.query_by_label("Nothing selected").is_none(), "still closed");
    // Everything on the page works without the panel.
    select_picture(&mut h);
    // The button is in the same place.
    click(&mut h, at);
    h.run_steps(3);
    assert!(h.query_by_label("Picture").is_some());

    let h = open();
    assert!(h.query_by_label("Nothing selected").is_some(), "open again");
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
    let path = std::env::temp_dir().join(format!("pdf-editor-{name}-{}.pdf", std::process::id()));
    std::fs::write(&path, out).unwrap();
    path
}

fn wheel(h: &mut Ui, y: f32) {
    let at = app(h).page_area().center();
    h.event(Event::PointerMoved(at));
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, y),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
    h.run_steps(30);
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

#[test]
fn toolbar_fits_into_small_windows() {
    let mut h = start(Some("chrome.pdf"));
    for width in [760.0, 860.0, 880.0, 950.0, 970.0, 1240.0] {
        h.set_size(vec2(width, 480.0));
        h.run_steps(4);
        // Zooming out is the leftmost button on the right, next to the page number.
        let page = h.query_by_label("Page 1 of 1").map(|n| n.rect().left());
        let right = page.unwrap_or(h.get_by_label("−").rect().left());
        let left = h.get_by_label("Letter").rect().right();
        assert!(left < right, "{width}: {left} {right}");
    }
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
    let second = Pos2::new(90.0, 330.0);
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
    click(&mut h, Pos2::new(90.0, 140.0));
    h.event(Event::PointerMoved(second));
    h.step();
    button(&mut h, second, true, Modifiers::COMMAND);
    button(&mut h, second, false, Modifiers::COMMAND);
    right_click(&mut h, second);
    h.get_by_label("Delete 2 pages").click();
    h.run_steps(4);
    assert_eq!(app(&mut h).open.as_ref().unwrap().pdf.pages(), [old[2], old[3]]);
    // Clicking elsewhere only closes the menu.
    right_click(&mut h, Pos2::new(90.0, 140.0));
    let empty = app(&mut h).page_area().center();
    click(&mut h, empty);
    h.run_steps(3);
    assert!(h.query_by_label("Delete page").is_none());
    assert_eq!(page_count(&mut h), 2);
    // The last page has to stay.
    right_click(&mut h, Pos2::new(90.0, 140.0));
    h.get_by_label("Delete page").click();
    h.run_steps(4);
    assert_eq!(page_count(&mut h), 1);
    right_click(&mut h, Pos2::new(90.0, 140.0));
    h.get_by_label("Delete page").click();
    h.run_steps(4);
    assert_eq!(page_count(&mut h), 1);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn page_list_is_visible_again_for_every_opened_file() {
    let path = std::env::temp_dir().join(format!("pdf-editor-pages-{}/settings.txt", std::process::id()));
    let mut h = start_with(Some("forms_and_clips.pdf"), || Settings::load_from(path.clone()));
    let wide = app(&mut h).page_area().width();
    // The panel on the right stays the way the user has set it.
    let right = h.get_by_label("»").rect().center();
    click(&mut h, right);
    h.run_steps(3);
    // A page is selected in the list when it is folded away.
    click(&mut h, Pos2::new(90.0, 160.0));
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
