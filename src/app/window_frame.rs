//! The frame of the window on Windows. The tabs can only be in the title bar there
//! if the system draws no frame at all. So the buttons of the window are drawn here,
//! and its size is changed by dragging the edges of the content.

use super::App;
use super::theme::{self, Sketch};
use eframe::egui::{
    self, Color32, CursorIcon, Event, PointerButton, Pos2, RawInput, Rect, ResizeDirection, Role, Sense, Ui, Vec2,
    ViewportCommand, WidgetInfo, pos2, vec2,
};

/// As wide as in other windows.
const BUTTON: f32 = 46.0;
/// The room for all three.
pub(super) const BUTTONS: f32 = 3.0 * BUTTON;
/// The red of other windows, with a white cross on it.
const CLOSE: Color32 = Color32::from_rgb(196, 43, 28);
/// How far from the edge of the window its size can be changed.
const EDGE: f32 = 5.0;
/// The same along the edges near a corner, which is harder to hit.
const CORNER: f32 = 14.0;

impl App {
    pub(super) fn draws_window_frame(&self) -> bool {
        cfg!(windows) && self.has_tabs_in_title_bar()
    }

    pub(super) fn show_window_frame(&self) {
        self.window_buttons();
        let pointer = self.ctx.input(|i| i.pointer.hover_pos().filter(|_| !i.pointer.any_down()));
        if let Some((_, cursor)) = pointer.and_then(|at| self.edge_at(at)) {
            self.ctx.set_cursor_icon(cursor);
        }
    }

    /// At the right end of the tabs.
    fn window_buttons(&self) {
        let Some(window) = self.window.as_ref().filter(|_| self.draws_window_frame()) else { return };
        let is_maximized = window.is_maximized();
        let (symbol, name) = if is_maximized { (Sketch::Restore, "Restore") } else { (Sketch::Maximize, "Maximize") };
        let buttons = [
            (Sketch::Minimize, "Minimize", ViewportCommand::Minimized(true)),
            (symbol, name, ViewportCommand::Maximized(!is_maximized)),
            (Sketch::Close, "Close", ViewportCommand::Close),
        ];
        let bar = self.tabs_area;
        // Above everything else, so that they also work while a question is open.
        let area = egui::Area::new(egui::Id::unique("window_buttons"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos2(bar.right() - BUTTONS, bar.top()));
        area.show(&self.ctx, |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.spacing_mut().interact_size.y = bar.height();
            ui.horizontal(|ui| {
                for (symbol, name, command) in buttons {
                    if window_button(ui, vec2(BUTTON, bar.height()), symbol, name) {
                        self.ctx.send_viewport_cmd(command);
                    }
                }
            });
        });
    }

    /// Clicks at the edges change the size of the window. They are taken away before
    /// anything that is drawn there gets them.
    pub(super) fn resize_at_edges(&self, input: &mut RawInput) {
        input.events.retain(|event| {
            let Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, .. } = event else {
                return true;
            };
            let Some((direction, _)) = self.edge_at(*pos) else { return true };
            self.ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
            false
        });
    }

    fn edge_at(&self, at: Pos2) -> Option<(ResizeDirection, CursorIcon)> {
        let is_maximized = self.window.as_ref().is_some_and(|w| w.is_maximized());
        if !self.draws_window_frame() || is_maximized {
            return None;
        }
        edge_at(self.ctx.viewport_rect(), at)
    }
}

/// The edge or corner of the window at this place, with the pointer to show there.
fn edge_at(window: Rect, at: Pos2) -> Option<(ResizeDirection, CursorIcon)> {
    if !window.contains(at) || window.shrink(EDGE).contains(at) {
        return None;
    }
    let (north, south) = (at.y < window.top() + CORNER, at.y > window.bottom() - CORNER);
    let (west, east) = (at.x < window.left() + CORNER, at.x > window.right() - CORNER);
    Some(match (north, south, west, east) {
        (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
        (true, _, _, true) => (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
        (_, true, true, _) => (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
        (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
        (true, ..) => (ResizeDirection::North, CursorIcon::ResizeNorth),
        (_, true, ..) => (ResizeDirection::South, CursorIcon::ResizeSouth),
        (_, _, true, _) => (ResizeDirection::West, CursorIcon::ResizeWest),
        _ => (ResizeDirection::East, CursorIcon::ResizeEast),
    })
}

/// Returns true when it is clicked.
fn window_button(ui: &mut Ui, size: Vec2, symbol: Sketch, name: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(size, Sense::CLICK);
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let palette = theme::palette(ui);
    let mut color = if ui.input(|i| i.focused) { palette.strong } else { palette.weak };
    if r.hovered() {
        let is_close = symbol == Sketch::Close;
        ui.painter().rect_filled(rect, 0, if is_close { CLOSE } else { palette.page_border });
        color = if is_close { Color32::WHITE } else { palette.strong };
    }
    theme::paint_sketch(ui, rect, symbol, color);
    r.clicked()
}
