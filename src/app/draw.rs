//! Drawing a new line, arrow or box on a page by dragging the mouse. An area to
//! black out or to make a link of is drawn in the same way.

use super::canvas::{PlacedPage, view_to_screen};
use super::handwriting::on_page;
use super::{ACCENT, App, Selected};
use crate::edit::{self, NewShape};
use crate::geom::Point;
use crate::scene::Selection;
use eframe::egui::{self, Color32, CursorIcon, PointerButton, Pos2, Rect, Stroke, Ui};
use lopdf::ObjectId;

/// A shorter drag, in pixels, was a click.
const SHORTEST: f32 = 4.0;
/// In points.
const THICKNESS: f64 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Tool {
    Line,
    Arrow,
    Frame,
    /// The area of a link.
    Link,
    /// Removes what is below.
    BlackOut,
}

impl Tool {
    fn label(self) -> &'static str {
        match self {
            Tool::Line => "Add line",
            Tool::Arrow => "Add arrow",
            Tool::Frame => "Add box",
            Tool::Link => "Add link",
            Tool::BlackOut => "Black out",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Tool::Line => "Drag on the page to draw a line. Shift keeps it straight, Esc cancels.",
            Tool::Arrow => "Drag on the page to where the arrow should point. Shift keeps it straight, Esc cancels.",
            Tool::Frame => "Drag on the page to draw a box. Shift makes a square, Esc cancels.",
            Tool::Link => "Drag over what should be a link, or click on a link to change it. Esc cancels.",
            Tool::BlackOut => "Drag over what should be removed for good. Esc ends this.",
        }
    }

    fn shape(self, from: Point, to: Point) -> NewShape {
        match self {
            Tool::Line => NewShape::Line(from, to),
            Tool::Arrow => NewShape::Arrow(from, to),
            Tool::Frame | Tool::Link | Tool::BlackOut => NewShape::Frame(from, to),
        }
    }

    /// Where the drag ends with Shift: a square, or a line in steps of 45°.
    fn straight(self, from: Point, to: Point) -> Point {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        if matches!(self, Tool::Frame | Tool::Link | Tool::BlackOut) {
            let side = dx.abs().max(dy.abs());
            return (from.0 + side.copysign(dx), from.1 + side.copysign(dy));
        }
        let step = std::f64::consts::FRAC_PI_4;
        let (sin, cos) = ((dy.atan2(dx) / step).round() * step).sin_cos();
        let length = dx * cos + dy * sin;
        (from.0 + length * cos, from.1 + length * sin)
    }
}

/// What the next drag on a page draws.
pub(super) struct Drawing {
    tool: Tool,
    /// The page and the first point, once the mouse is down. In points from the
    /// top left corner of the page.
    start: Option<(ObjectId, Point)>,
}

impl App {
    pub(super) fn start_drawing(&mut self, tool: Tool) {
        self.finish_edits();
        self.selected = None;
        self.placing_text = false;
        self.drawing = Some(Drawing { tool, start: None });
        self.notify(tool.hint());
    }

    pub(super) fn cancel_drawing(&mut self) {
        if self.drawing.take().is_some() {
            self.message = None;
        }
    }

    /// Follow the pointer and show what it draws.
    pub(super) fn draw(&mut self, ui: &Ui, bg: &egui::Response, visible: &[PlacedPage]) {
        let page_at = |pos: Pos2| visible.iter().find(|p| p.rect.contains(pos)).copied();
        let pointer = bg.hover_pos().or(bg.interact_pointer_pos());
        if pointer.and_then(page_at).is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        if self.drawing.as_ref().is_some_and(|d| d.tool == Tool::Link) {
            self.show_links(ui, visible);
            if bg.clicked() && pointer.is_some_and(|pos| self.change_link_at(pos, visible)) {
                return;
            }
        }
        let zoom = self.canvas.zoom;
        let Some(drawing) = &mut self.drawing else { return };
        if bg.drag_started_by(PointerButton::Primary)
            && let Some(press) = ui.input(|i| i.pointer.press_origin())
            && let Some(page) = page_at(press)
        {
            drawing.start = Some((page.id, on_page(page.rect, zoom, press)));
        }
        let (tool, Some((id, from))) = (drawing.tool, drawing.start) else { return };
        let Some(page) = visible.iter().find(|p| p.id == id) else { return };
        let Some(pos) = bg.interact_pointer_pos() else { return };
        let mut to = on_page(page.rect, zoom, pos);
        if ui.input(|i| i.modifiers.shift) {
            to = tool.straight(from, to);
        }
        let shape = tool.shape(from, to);
        let painter = ui.painter().with_clip_rect(page.rect);
        let point = |p: &Point| view_to_screen(page.rect, zoom, *p);
        let (color, fill) = match tool {
            // What is below can still be seen until the mouse is released.
            Tool::BlackOut => (Color32::BLACK, Color32::from_black_alpha(150)),
            Tool::Link => (ACCENT, ACCENT.gamma_multiply(0.1)),
            _ => (Color32::BLACK, Color32::TRANSPARENT),
        };
        painter.rect_filled(Rect::from_two_pos(point(&from), point(&to)), 0.0, fill);
        for line in shape.lines(THICKNESS) {
            let points = line.iter().map(point).collect();
            painter.line(points, Stroke::new(THICKNESS as f32 * zoom, color));
        }
        if !bg.drag_stopped() {
            return;
        }
        let (width, height) = ((to.0 - from.0).abs(), (to.1 - from.1).abs());
        // A line can be flat, but nobody could click on a flat link.
        let size = if tool == Tool::Link { width.min(height) } else { width.hypot(height) };
        if size as f32 * zoom < SHORTEST {
            // Try again.
            drawing.start = None;
            return;
        }
        if tool == Tool::BlackOut {
            // There often is more than one place.
            drawing.start = None;
            self.black_out(id, (from, to));
            return;
        }
        self.cancel_drawing();
        if tool == Tool::Link {
            self.link_area(id, (from, to));
        } else {
            self.add_shape(id, tool, &shape);
        }
    }

    fn black_out(&mut self, page: ObjectId, corners: (Point, Point)) {
        let Some(scene) = self.scene(page) else { return };
        let Some(open) = &mut self.open else { return };
        let done = match edit::redact(&mut open.pdf, &scene, corners, &self.engine) {
            Ok(done) => done,
            Err(e) => {
                open.pdf.rollback();
                self.error(e);
                return;
            }
        };
        open.pdf.commit(Tool::BlackOut.label());
        self.notify(match (done.is_mentioned, done.is_picture) {
            (true, _) => "Removed from the page. But the title of the file or a bookmark still has some of this text.",
            (_, true) => "Removed. The page is a picture now, because not everything on it could be read for certain.",
            _ => "Removed. Save the file to make it final. Drag over more, or press Esc.",
        });
    }

    fn add_shape(&mut self, page: ObjectId, tool: Tool, shape: &NewShape) {
        let Some(scene) = self.scene(page) else { return };
        let Some(open) = &mut self.open else { return };
        if let Err(e) = edit::add_shape(&mut open.pdf, &scene, shape, [0.0; 3], THICKNESS) {
            open.pdf.rollback();
            self.error(e);
            return;
        }
        open.pdf.commit(tool.label());
        let count = self.scene(page).map_or(0, |s| s.drawings.len());
        self.selected = count.checked_sub(1).map(|i| Selected { page, sel: Selection::Drawing(vec![i]) });
    }
}

#[cfg(test)]
mod tests {
    use super::Tool;

    #[test]
    fn shift_makes_lines_straight_and_boxes_square() {
        let near = |a: (f64, f64), b: (f64, f64)| assert!((a.0 - b.0).hypot(a.1 - b.1) < 1e-9, "{a:?} {b:?}");
        near(Tool::Line.straight((10.0, 10.0), (110.0, 14.0)), (110.0, 10.0));
        near(Tool::Arrow.straight((0.0, 0.0), (-4.0, -6.0)), (-5.0, -5.0));
        near(Tool::Frame.straight((0.0, 0.0), (-30.0, 50.0)), (-50.0, 50.0));
    }
}
