//! Selecting everything in an area: hold Shift and drag over the page.

use super::canvas::{PlacedPage, grown, to_page, to_screen};
use super::handwriting::on_page;
use super::{ACCENT, App, Selected};
use crate::geom::{Affine, Point, quad_contains};
use crate::group::in_area;
use crate::scene::Selection;
use eframe::egui::{self, CursorIcon, Key, PointerButton, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, vec2};
use lopdf::ObjectId;

/// The area that is being dragged. It ends at the pointer, but not beyond its page.
#[derive(Clone, Copy)]
pub(super) struct Area {
    page: ObjectId,
    /// Where it began, in points from the top left corner of the page.
    from: Point,
}

impl App {
    /// Follow the pointer and select what is in the area. Returns false if there is
    /// none. `is_grip` tells where Shift already has a meaning.
    pub(super) fn mark_area(
        &mut self,
        ui: &Ui,
        bg: &egui::Response,
        visible: &[PlacedPage],
        is_grip: impl Fn(Pos2) -> bool,
    ) -> bool {
        let (has_shift, is_cancelled) = ui.input(|i| (i.modifiers.shift, i.key_pressed(Key::Escape)));
        if has_shift
            && bg.drag_started_by(PointerButton::Primary)
            && let Some(press) = ui.input(|i| i.pointer.press_origin()).filter(|p| !is_grip(*p))
        {
            self.start_area(press, visible);
        }
        let Some(area) = self.canvas.marked else { return false };
        if is_cancelled {
            (self.canvas.marked, self.selected) = (None, None);
            return true;
        }
        // The page can be out of sight by now, because the view scrolls along.
        let place = self.canvas.places.iter().find(|p| p.id == area.page).copied();
        if let (Some(place), Some(pos)) = (place, bg.interact_pointer_pos()) {
            self.drag_area(ui, area, place, pos);
        }
        if !bg.dragged() {
            self.canvas.marked = None;
        }
        true
    }

    /// Start on the page at the pointer or, beside the pages, on the closest one.
    fn start_area(&mut self, press: Pos2, visible: &[PlacedPage]) {
        self.finish_edits();
        self.selected = None;
        let away = |p: &PlacedPage| p.rect.distance_sq_to_pos(press);
        let page = visible.iter().min_by(|a, b| away(a).total_cmp(&away(b)));
        self.canvas.marked = page.map(|p| Area { page: p.id, from: on_page(p.rect, self.canvas.zoom, press) });
    }

    fn drag_area(&mut self, ui: &Ui, Area { page, from }: Area, place: PlacedPage, pos: Pos2) {
        let zoom = self.canvas.zoom;
        let to = on_page(place.rect, zoom, pos);
        let Some(scene) = self.scene(page) else { return };
        let Some(from_view) = scene.page_box.to_view().invert() else { return };
        let sel = in_area(&scene, [from, to].map(|p| from_view.apply(p)), self.granularity);
        self.selected = sel.map(|sel| Selected { page, sel });

        self.paint_selected(ui, &to_screen(&scene, place.rect, zoom));
        let corner = |p: Point| place.rect.min + vec2(p.0 as f32, p.1 as f32) * zoom;
        let rect = Rect::from_two_pos(corner(from), corner(to));
        ui.painter().rect(rect, 0, ACCENT.gamma_multiply(0.06), Stroke::new(1.0, ACCENT), StrokeKind::Middle);
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);

        // Only in the direction of the drag, which may have begun at the edge.
        let view = self.page_area();
        let scroll = self.edge_scroll(view, Some(pos));
        let goes_on_above = scroll > 0.0 && to.1 < from.1 && place.rect.top() < view.top();
        let goes_on_below = scroll < 0.0 && to.1 > from.1 && place.rect.bottom() > view.bottom();
        if goes_on_above || goes_on_below {
            ui.scroll_with_delta(vec2(0.0, scroll));
        }
    }

    /// Color everything that is selected, also during a change.
    pub(super) fn paint_selected(&mut self, ui: &Ui, to_screen: &Affine) {
        let (Some(scene), Some(selected)) = (self.selection_scene(), &self.selected) else { return };
        let m = self.adjust.as_ref().map_or(Affine::IDENTITY, |a| a.m).then(to_screen);
        for quad in scene.quads(&selected.sel) {
            let corners = quad.map(|p| m.apply(p)).map(|(x, y)| Pos2::new(x as f32, y as f32));
            // Lines are thin.
            let points = grown(&corners, 1.0).to_vec();
            ui.painter().add(Shape::convex_polygon(points, ACCENT.gamma_multiply(0.18), Stroke::NONE));
        }
    }

    /// Whether several things are selected together.
    pub(super) fn has_group(&self) -> bool {
        self.selected.as_ref().is_some_and(|s| matches!(s.sel, Selection::Group(_)))
    }

    /// The same, but only at a screen position on a page.
    pub(super) fn is_on_group(&mut self, pos: Pos2, page: PlacedPage) -> bool {
        self.finish_adjust();
        let Some(Selected { page: own, sel }) = self.selected.clone() else { return false };
        if own != page.id || !matches!(sel, Selection::Group(_)) {
            return false;
        }
        let Some(scene) = self.scene(own) else { return false };
        let p = to_page(&scene, page.rect, self.canvas.zoom, pos);
        p.is_some_and(|p| quad_contains(&scene.quad(&sel), p, 0.0))
    }
}
