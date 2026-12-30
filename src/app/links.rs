//! Following the links on a page. While reading, that takes a click. While editing, it
//! also needs ⌘ or Ctrl, because a click is for the text there.

use super::canvas::{PlacedPage, page_under, screen_to_view};
use super::{App, theme};
use crate::link::{self, Target};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Modifiers, OpenUrl, Pos2, Ui, text::{LayoutJob, TextWrapping}, vec2,
};

/// Around the text that tells where a link leads.
const PADDING: egui::Vec2 = vec2(10.0, 5.0);

impl App {
    /// The link below the pointer, if a click opens it now. Where it leads is shown
    /// in any case.
    pub(super) fn link_below(&self, ui: &Ui, bg: &egui::Response, visible: &[PlacedPage]) -> Option<Target> {
        let is_adding = self.placing_text || self.handwriting.is_some() || self.drawing.is_some();
        if is_adding || bg.dragged() {
            return None;
        }
        let target = self.link_at(bg.hover_pos().or(bg.interact_pointer_pos())?, visible)?;
        // On a Mac it is ⌘, but many people are used to Ctrl from other systems.
        let opens = self.settings.read_mode || ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let place = match &target {
            Target::Address(address) => address.clone(),
            Target::Page { page, .. } => {
                let pages = self.open.as_ref()?.pdf.pages();
                format!("Page {}", pages.iter().position(|p| p == page)? + 1)
            }
        };
        if opens {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            self.show_place(ui, place);
        } else {
            self.show_place(ui, format!("{}-click: {place}", ui.ctx().format_modifiers(Modifiers::COMMAND)));
        }
        opens.then_some(target)
    }

    /// Fields of a form are on top of links.
    fn link_at(&self, pos: Pos2, visible: &[PlacedPage]) -> Option<Target> {
        let page = page_under(visible, pos).filter(|_| self.field_at(pos, visible).is_none())?;
        let pdf = &self.open.as_ref()?.pdf;
        let from_view = pdf.page_box(page.id).to_view().invert()?;
        link::at(pdf, page.id, from_view.apply(screen_to_view(page.rect, self.canvas.zoom, pos)))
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
