//! Writing on a page with the mouse or a pen, such as a signature. All of it
//! becomes one shape, which can be moved, resized and recolored like others.

use super::canvas::PlacedPage;
use super::theme::{self, icons};
use super::{App, Selected, divider};
use crate::edit;
use crate::geom::Point;
use crate::scene::Selection;
use eframe::egui::color_picker::{Alpha, color_picker_color32};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, DragValue, Event, Mesh, PointerButton, Popup, PopupCloseBehavior, Pos2, Rect, Response,
    Role, Sense, Stroke, Ui, Vec2, WidgetInfo, ecolor::Hsva, vec2,
};
use lopdf::ObjectId;

const COLORS: [(&str, [u8; 3]); 3] = [("Black", [0, 0, 0]), ("Blue", [20, 60, 170]), ("Red", [205, 30, 35])];
/// In points.
const WIDTHS: [(&str, f64); 3] = [("Thin", 1.0), ("Medium", 1.8), ("Thick", 3.2)];
const WIDTH_RANGE: std::ops::RangeInclusive<f64> = 0.2..=50.0;
/// The next point of a line is at least this many pixels away.
const STEP: f32 = 1.5;

/// What the pen looks like: something from the lists above, or a choice of the user.
#[derive(Clone, Copy)]
pub(super) struct Pen {
    color: [u8; 3],
    /// In points.
    width: f64,
}

impl Default for Pen {
    fn default() -> Self {
        Self { color: COLORS[0].1, width: WIDTHS[1].1 }
    }
}

/// What was written and is not part of the document yet.
#[derive(Default)]
pub(super) struct Handwriting {
    /// All of it is on the same page.
    page: Option<ObjectId>,
    /// Where the pen was, in points from the top left corner of the page.
    lines: Vec<Vec<Point>>,
    /// The mouse button is down, so the last line goes on.
    is_drawing: bool,
    /// The number for the width has the keyboard focus.
    is_typing_width: bool,
}

/// How writing ends.
enum End {
    Keep,
    Discard,
}

/// A screen position in points from the top left corner of a page.
pub(super) fn on_page(page: Rect, zoom: f32, pos: Pos2) -> Point {
    let v = (page.clamp(pos) - page.min) / zoom;
    (v.x as f64, v.y as f64)
}

impl App {
    pub(super) fn start_handwriting(&mut self) {
        self.finish_edits();
        self.selected = None;
        self.placing_text = false;
        self.handwriting = Some(Handwriting::default());
        self.notify("Write on the page. Enter finishes, Esc cancels.");
    }

    /// Put what was written on the page and stop writing.
    pub(super) fn finish_handwriting(&mut self) {
        if let Some(written) = self.handwriting.take() {
            self.keep_handwriting(&written);
        }
    }

    fn keep_handwriting(&mut self, written: &Handwriting) {
        let Some(page) = written.page.filter(|_| !written.lines.is_empty()) else { return };
        let Some(scene) = self.scene(page) else { return };
        let Some(open) = &mut self.open else { return };
        let color = self.pen.color.map(|v| v as f32 / 255.0);
        if let Err(e) = edit::add_handwriting(&mut open.pdf, &scene, &written.lines, color, self.pen.width) {
            open.pdf.rollback();
            self.error(e);
            return;
        }
        open.pdf.commit("Add handwriting");
        let count = self.scene(page).map_or(0, |s| s.drawings.len());
        self.selected = count.checked_sub(1).map(|i| Selected { page, sel: Selection::Drawing(vec![i]) });
    }

    /// Whether something was written that is not part of the document yet.
    pub(super) fn has_handwriting(&self) -> bool {
        self.handwriting.as_ref().is_some_and(|w| !w.lines.is_empty())
    }

    /// Take back the last line. Returns false if there is none.
    pub(super) fn undo_line(&mut self) -> bool {
        let Some(written) = &mut self.handwriting else { return false };
        written.is_drawing = false;
        written.lines.pop().is_some()
    }

    /// Follow the pointer and show what was written.
    pub(super) fn write(&mut self, ui: &Ui, bg: &egui::Response, visible: &[PlacedPage]) {
        let page_at = |pos: Pos2| visible.iter().find(|p| p.rect.contains(pos)).copied();
        if bg.hover_pos().or(bg.interact_pointer_pos()).and_then(page_at).is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        // The pointer can move several times in a frame. With only its last
        // position, fast writing would have corners.
        let (events, is_down) = ui.input(|i| (i.events.clone(), i.pointer.primary_down()));
        for event in events {
            match event {
                Event::PointerButton { pos, button: PointerButton::Primary, pressed, .. } => {
                    self.continue_line(pos, visible);
                    self.end_line();
                    // Not on the bar with the colors. A quick dot can begin and end in one frame.
                    if pressed && (bg.is_pointer_button_down_on() || bg.clicked()) && let Some(page) = page_at(pos) {
                        // A click that closes the color picker leaves no dot.
                        if Popup::is_any_open(ui.ctx()) {
                            Popup::close_all(ui.ctx());
                        } else {
                            self.begin_line(page, pos);
                        }
                    }
                }
                Event::PointerMoved(pos) => self.continue_line(pos, visible),
                _ => {}
            }
        }
        if !is_down {
            self.end_line();
        }
        self.paint_handwriting(ui, visible);
    }

    fn begin_line(&mut self, page: PlacedPage, pos: Pos2) {
        // What is on another page becomes a shape of its own.
        let is_elsewhere = |w: &mut Handwriting| w.page != Some(page.id) && !w.lines.is_empty();
        if let Some(before) = self.handwriting.take_if(is_elsewhere) {
            self.keep_handwriting(&before);
            self.selected = None;
        }
        let zoom = self.canvas.zoom;
        let written = self.handwriting.get_or_insert_default();
        written.page = Some(page.id);
        written.lines.push(vec![on_page(page.rect, zoom, pos)]);
        written.is_drawing = true;
    }

    fn continue_line(&mut self, pos: Pos2, visible: &[PlacedPage]) {
        let zoom = self.canvas.zoom;
        let Some(written) = self.handwriting.as_mut().filter(|w| w.is_drawing) else { return };
        let Some(page) = visible.iter().find(|p| Some(p.id) == written.page) else { return };
        let Some(line) = written.lines.last_mut() else { return };
        let at = on_page(page.rect, zoom, pos);
        let is_far = |p: &Point| (at.0 - p.0).hypot(at.1 - p.1) as f32 * zoom >= STEP;
        if line.last().is_none_or(is_far) {
            line.push(at);
        }
    }

    fn end_line(&mut self) {
        if let Some(written) = &mut self.handwriting {
            written.is_drawing = false;
        }
    }

    fn paint_handwriting(&self, ui: &Ui, visible: &[PlacedPage]) {
        let Some(written) = &self.handwriting else { return };
        let Some(page) = visible.iter().find(|p| Some(p.id) == written.page) else { return };
        let [r, g, b] = self.pen.color;
        let color = Color32::from_rgb(r, g, b);
        let zoom = self.canvas.zoom;
        let width = self.pen.width as f32 * zoom;
        let painter = ui.painter().with_clip_rect(page.rect);
        for line in &written.lines {
            let points: Vec<Pos2> =
                line.iter().map(|p| page.rect.min + vec2(p.0 as f32, p.1 as f32) * zoom).collect();
            // Round ends. For a dot, this is all there is.
            for end in [points.first(), points.last()].into_iter().flatten() {
                painter.circle_filled(*end, width / 2.0, color);
            }
            if points.len() > 1 {
                painter.line(points, Stroke::new(width, color));
            }
        }
    }

    /// Color and width of the pen, above the page. Only there while writing.
    pub(super) fn handwriting_bar(&mut self) {
        if self.handwriting.is_none() {
            return;
        }
        let has_lines = self.has_handwriting();
        let mut end = None;
        let area = egui::Area::new(egui::Id::unique("handwriting"))
            .order(egui::Order::Middle)
            .sense(Sense::click())
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(self.page_area().center_top() + vec2(0.0, 12.0));
        area.show(&self.ctx.clone(), |ui| {
            let frame = egui::Frame::popup(ui.style());
            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (name, color) in COLORS {
                        let [r, g, b] = color;
                        if dot(ui, 6.5, Color32::from_rgb(r, g, b), self.pen.color == color, name) {
                            self.pen.color = color;
                        }
                    }
                    any_color(ui, &mut self.pen.color);
                    divider(ui);
                    let strong = theme::palette(ui).strong;
                    for (name, width) in WIDTHS {
                        if dot(ui, 1.0 + width as f32 * 1.4, strong, self.pen.width == width, name) {
                            self.pen.width = width;
                        }
                    }
                    ui.add_space(4.0);
                    let number = DragValue::new(&mut self.pen.width).speed(0.05).range(WIDTH_RANGE).max_decimals(1).suffix(" pt");
                    let number = ui.add_sized([58.0, theme::HEIGHT], number).on_hover_text("Width: drag, or click to type");
                    if let Some(written) = &mut self.handwriting {
                        written.is_typing_width = number.has_focus();
                    }
                    divider(ui);
                    let undo = theme::icon_button(ui, has_lines, icons::UNDO, "Undo the last line");
                    if undo.on_hover_text("Undo the last line").clicked() {
                        self.undo_line();
                    }
                    ui.add_space(6.0);
                    if ui.button("Cancel").clicked() {
                        end = Some(End::Discard);
                    }
                    ui.add_space(4.0);
                    if theme::primary(ui, "Done").clicked() {
                        end = Some(End::Keep);
                    }
                });
            });
        });
        match end {
            Some(End::Keep) => self.finish_handwriting(),
            Some(End::Discard) => self.discard_handwriting(),
            None => {}
        }
    }

    /// Whether Esc is for the color picker or the width, and not for what was written.
    pub(super) fn is_choosing_pen(&self) -> bool {
        self.handwriting.as_ref().is_some_and(|w| w.is_typing_width || Popup::is_any_open(&self.ctx))
    }

    pub(super) fn discard_handwriting(&mut self) {
        if self.handwriting.take().is_some() {
            self.message = None;
        }
    }
}

/// A round button for a color or a width.
pub(super) fn dot(ui: &mut Ui, radius: f32, color: Color32, is_chosen: bool, name: &str) -> bool {
    let r = choice(ui, is_chosen, name);
    // The outline shows black in the dark mode.
    ui.painter().circle(r.rect.center(), radius, color, Stroke::new(1.0, theme::palette(ui).weak));
    r.clicked()
}

/// A color wheel that opens a picker for every other color. A color from there
/// is shown in its middle.
fn any_color(ui: &mut Ui, color: &mut [u8; 3]) {
    const RADIUS: f32 = 7.5;
    const PARTS: u32 = 36;
    let is_own = COLORS.iter().all(|(_, c)| c != color);
    let r = choice(ui, is_own, "Other color");
    let center = r.rect.center();
    let mut wheel = Mesh::default();
    wheel.colored_vertex(center, Color32::WHITE);
    for i in 0..=PARTS {
        let turn = i as f32 / PARTS as f32;
        wheel.colored_vertex(center + RADIUS * Vec2::angled(turn * std::f32::consts::TAU), Hsva::new(turn, 1.0, 1.0, 1.0).into());
        if i > 0 {
            wheel.add_triangle(0, i, i + 1);
        }
    }
    let p = theme::palette(ui);
    ui.painter().add(wheel);
    ui.painter().circle_stroke(center, RADIUS, Stroke::new(1.0, p.weak));
    let [red, green, blue] = *color;
    let mut picked = Color32::from_rgb(red, green, blue);
    if is_own {
        ui.painter().circle(center, 4.5, picked, Stroke::new(1.0, p.surface));
    }
    let picker = Popup::menu(&r).gap(6.0).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    picker.show(|ui| {
        ui.spacing_mut().slider_width = 275.0;
        if color_picker_color32(ui, &mut picked, Alpha::Opaque) {
            *color = [picked.r(), picked.g(), picked.b()];
        }
    });
}

/// The space for a round button, and its background.
fn choice(ui: &mut Ui, is_chosen: bool, name: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(theme::HEIGHT), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, is_chosen, name));
    let p = theme::palette(ui);
    if is_chosen {
        ui.painter().rect_filled(rect, 7, p.tint);
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 7, p.field_hovered);
    }
    r.on_hover_text(name)
}
