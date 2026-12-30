//! Following the links on a page. While reading, that takes a click. While editing, it
//! also needs ⌘ or Ctrl, because a click is for the text there.

use super::canvas::{PlacedPage, page_under, screen_to_view, view_to_screen};
use super::{ACCENT, App, theme};
use crate::geom::Point;
use crate::link::{self, Target};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Modifiers, OpenUrl, Pos2, Rect, StrokeKind, Ui,
    text::{LayoutJob, TextWrapping}, vec2,
};
use lopdf::ObjectId;

/// Around the text that tells where a link leads.
const PADDING: egui::Vec2 = vec2(10.0, 5.0);

/// The address, or the number of the page.
pub(super) fn place_name(target: &Target, pages: &[ObjectId]) -> Option<String> {
    match target {
        Target::Address(address) => Some(address.clone()),
        Target::Page { page, .. } => pages.iter().position(|p| p == page).map(|i| format!("Page {}", i + 1)),
    }
}

impl App {
    /// The link below the pointer, if a click opens it now. Where it leads is shown
    /// in any case.
    pub(super) fn link_below(&mut self, ui: &Ui, bg: &egui::Response, visible: &[PlacedPage]) -> Option<Target> {
        let is_adding = self.placing_text || self.handwriting.is_some() || self.drawing.is_some();
        if is_adding || bg.dragged() {
            return None;
        }
        let target = self.link_at(bg.hover_pos().or(bg.interact_pointer_pos())?, visible)?;
        // On a Mac it is ⌘, but many people are used to Ctrl from other systems.
        let opens = self.settings.read_mode || ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let place = place_name(&target, self.open.as_ref()?.pdf.pages())?;
        if opens {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            self.show_place(ui, place);
        } else {
            self.show_place(ui, format!("{}-click: {place}", ui.ctx().format_modifiers(Modifiers::COMMAND)));
        }
        opens.then_some(target)
    }

    /// Fields of a form are on top of links. An address that is only written there works
    /// like a link, because nobody sees the difference.
    fn link_at(&mut self, pos: Pos2, visible: &[PlacedPage]) -> Option<Target> {
        let (page, point) = self.point_at(pos, visible).filter(|_| self.field_at(pos, visible).is_none())?;
        let target = link::at(&self.open.as_ref()?.pdf, page, point);
        target.or_else(|| link::written_at(&*self.scene(page)?, point))
    }

    /// The page at a screen position, and the point there in page space.
    pub(super) fn point_at(&self, pos: Pos2, visible: &[PlacedPage]) -> Option<(ObjectId, Point)> {
        let page = page_under(visible, pos)?;
        let from_view = self.open.as_ref()?.pdf.page_box(page.id).to_view().invert()?;
        Some((page.id, from_view.apply(screen_to_view(page.rect, self.canvas.zoom, pos))))
    }

    /// Frame all links, because most of them cannot be seen on a page.
    pub(super) fn show_links(&self, ui: &Ui, visible: &[PlacedPage]) {
        let Some(open) = &self.open else { return };
        for page in visible {
            let to_view = open.pdf.page_box(page.id).to_view();
            let point = |p: Point| view_to_screen(page.rect, self.canvas.zoom, to_view.apply(p));
            for area in link::places(&open.pdf, page.id) {
                let area = Rect::from_two_pos(point((area.x0, area.y0)), point((area.x1, area.y1)));
                ui.painter().rect(area, 2, ACCENT.gamma_multiply(0.1), (1.0, ACCENT), StrokeKind::Outside);
            }
        }
    }

    /// Like in a browser, at the lower left corner of the pages.
    fn show_place(&self, ui: &Ui, text: String) {
        let area = self.page_area().shrink(8.0);
        let mut job = LayoutJob::simple_singleline(text, FontId::proportional(13.0), Color32::WHITE);
        job.wrap = TextWrapping::truncate_at_width(area.width() - 2.0 * PADDING.x);
        let text = ui.painter().layout_job(job);
        let back = Align2::LEFT_BOTTOM.anchor_size(area.left_bottom(), text.size() + 2.0 * PADDING);
        ui.painter().rect_filled(back, 6, theme::palette(ui).toast);
        ui.painter().galley(back.min + PADDING, text, Color32::WHITE);
    }

    pub(super) fn open_link(&mut self, target: &Target) {
        match target {
            Target::Address(address) => self.ctx.open_url(OpenUrl::new_tab(address)),
            Target::Page { page, down } => {
                self.finish_edits();
                (self.canvas.go_to, self.canvas.go_down) = (Some(*page), *down as f32);
                self.ctx.request_repaint();
            }
        }
    }
}
