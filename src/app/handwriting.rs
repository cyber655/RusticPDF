//! Writing on a page with the mouse or a pen, such as a signature. All of it
//! becomes one shape, which can be moved, resized and recolored like others.

use super::canvas::PlacedPage;
use super::theme::{self, icons};
use super::{App, Selected, divider};
use crate::edit;
use crate::geom::Point;
use crate::scene::Selection;
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Event, PointerButton, Pos2, Rect, Role, Sense, Stroke, Ui, Vec2, WidgetInfo, vec2,
};
use lopdf::ObjectId;

const COLORS: [(&str, [u8; 3]); 3] = [("Black", [0, 0, 0]), ("Blue", [20, 60, 170]), ("Red", [205, 30, 35])];
/// In points.
const WIDTHS: [(&str, f64); 3] = [("Thin", 1.0), ("Medium", 1.8), ("Thick", 3.2)];
/// The next point of a line is at least this many pixels away.
const STEP: f32 = 1.5;

/// What the pen looks like: places in the lists above.
#[derive(Clone, Copy)]
pub(super) struct Pen {
    color: usize,
    width: usize,
}

impl Default for Pen {
    fn default() -> Self {
        Self { color: 0, width: 1 }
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
}

/// How writing ends.
enum End {
    Keep,
    Discard,
}

fn on_page(page: Rect, zoom: f32, pos: Pos2) -> Point {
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
        let color = COLORS[self.pen.color].1.map(|v| v as f32 / 255.0);
        let width = WIDTHS[self.pen.width].1;
        if let Err(e) = edit::add_handwriting(&mut open.pdf, &scene, &written.lines, color, width) {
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
                        self.begin_line(page, pos);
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
        let [r, g, b] = COLORS[self.pen.color].1;
        let color = Color32::from_rgb(r, g, b);
        let zoom = self.canvas.zoom;
        let width = WIDTHS[self.pen.width].1 as f32 * zoom;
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
                    for (i, (name, [r, g, b])) in COLORS.into_iter().enumerate() {
                        if dot(ui, 6.5, Color32::from_rgb(r, g, b), self.pen.color == i, name) {
                            self.pen.color = i;
                        }
                    }
                    divider(ui);
                    let strong = theme::palette(ui).strong;
                    for (i, (name, width)) in WIDTHS.into_iter().enumerate() {
                        if dot(ui, 1.0 + width as f32 * 1.4, strong, self.pen.width == i, name) {
                            self.pen.width = i;
                        }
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

    pub(super) fn discard_handwriting(&mut self) {
        if self.handwriting.take().is_some() {
            self.message = None;
        }
    }
}

/// A round button for a color or a width.
fn dot(ui: &mut Ui, radius: f32, color: Color32, is_chosen: bool, name: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(theme::HEIGHT), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, is_chosen, name));
    let p = theme::palette(ui);
    if is_chosen {
        ui.painter().rect_filled(rect, 7, p.tint);
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 7, p.field_hovered);
    }
    // The outline shows black in the dark mode.
    ui.painter().circle(rect.center(), radius, color, Stroke::new(1.0, p.weak));
    r.on_hover_text(name).clicked()
}
