//! Choosing another font for text, from those on this computer.

use super::canvas::Ending;
use super::{App, Selected, theme};
use crate::scene::Selection;
use eframe::egui::{
    Align2, FontId, Key, Modifiers, PopupCloseBehavior, Role, ScrollArea, Sense, TextEdit, Ui, WidgetInfo,
    text::LayoutJob, text::TextWrapping, vec2,
};

const ROW: f32 = 26.0;
const LIST_HEIGHT: f32 = 320.0;

/// Whether a font, by its name in the PDF, belongs to a family: "Arial-BoldMT"
/// is from "Arial", but "ArialNarrow" is not.
fn is_from(font: &str, family: &str) -> bool {
    let family: String = family.chars().filter(|c| !c.is_whitespace()).collect();
    let Some(rest) = font.strip_prefix(&family) else { return false };
    let rest = rest.strip_prefix("PS").unwrap_or(rest);
    ["", "MT"].contains(&rest) || rest.starts_with('-')
}

impl App {
    /// Shows the font of the text. A click opens the list to choose from.
    pub(super) fn font_button(&mut self, ui: &mut Ui, font: &str) {
        let width = ui.available_width();
        let (rect, button) = ui.allocate_exact_size(vec2(width, theme::HEIGHT), Sense::click());
        button.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::Button, true, "Change the font");
            info.current_text_value = Some(font.into());
            info
        });
        theme::paint_field(ui, rect);
        theme::paint_icon(ui, rect.with_min_x(rect.right() - theme::HEIGHT), theme::icons::DOWN, 14.0, theme::palette(ui).weak);
        let mut job = LayoutJob::simple_singleline(font.into(), FontId::proportional(13.5), ui.visuals().text_color());
        job.wrap = TextWrapping::truncate_at_width(width - theme::HEIGHT - 10.0);
        let galley = ui.painter().layout_job(job);
        let at = rect.left_center() + vec2(10.0, -galley.size().y / 2.0);
        ui.painter().galley(at, galley, ui.visuals().text_color());

        let popup = theme::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        let chosen = popup.show(|ui| self.font_list(ui, width, font, button.clicked()));
        if let Some(family) = chosen.and_then(|c| c.inner) {
            self.set_font(family);
        }
    }

    /// `opened`: the list appears in this frame.
    fn font_list(&mut self, ui: &mut Ui, width: f32, font: &str, opened: bool) -> Option<String> {
        // With its frame, the list is as wide as the button.
        let width = width - ui.spacing().menu_margin.sum().x;
        ui.set_width(width);
        if opened {
            self.font_search.clear();
        }
        let search = ui.add(TextEdit::singleline(&mut self.font_search).hint_text("Search").desired_width(width));
        if opened {
            search.request_focus();
        }
        // These keys are for the list and must not end typing on the page.
        let (enter, escape) = ui.input_mut(|i| {
            (i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape))
        });
        if escape {
            ui.close();
            return None;
        }
        if enter {
            search.request_focus();
        }
        let wanted = self.font_search.trim().to_lowercase();
        let families = self.open.as_mut()?.pdf.fonts.families();
        let found: Vec<&str> = families.filter(|f| f.to_lowercase().contains(&wanted)).collect();
        if found.is_empty() {
            ui.weak("No font with this name");
            return None;
        }
        let mut chosen = None;
        if enter && !wanted.is_empty() {
            chosen = Some(found[0].to_string());
        }
        let current = found.iter().position(|f| is_from(font, f));
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = ScrollArea::vertical().max_height(LIST_HEIGHT).auto_shrink([false, true]);
        if opened && let Some(i) = current {
            area = area.vertical_scroll_offset((i as f32 * ROW - LIST_HEIGHT / 2.0).max(0.0));
        } else if search.changed() {
            area = area.vertical_scroll_offset(0.0);
        }
        area.show_rows(ui, ROW, found.len(), |ui, rows| {
            for i in rows {
                if font_row(ui, found[i], current == Some(i)) {
                    chosen = Some(found[i].to_string());
                }
            }
        });
        if chosen.is_some() {
            ui.close();
        }
        chosen
    }

    /// Give the selected, marked or edited text another font.
    pub fn set_font(&mut self, family: String) {
        if let Some(e) = &mut self.editor {
            e.set_font(family);
            return;
        }
        self.finish_adjust();
        let Some(Selected { page, sel }) = self.selected.clone() else { return };
        // The same as typing without typing anything: lines break again, and what
        // is below makes way.
        self.start_typing(None, None);
        let Some(e) = &mut self.editor else { return };
        let part = match sel {
            Selection::Text { .. } => e.mark_selected(&sel),
            _ => None,
        };
        e.set_font(family);
        if !self.write_typed() {
            return;
        }
        let quad = part.and_then(|p| self.editor.as_ref()?.quad_of(&p));
        self.finish_text_editor(Ending::Keep);
        // Only a part of the line was selected.
        if let Some(quad) = quad
            && let Some(scene) = self.scene(page)
            && let Some(sel) = scene.find_near(&Selection::Text { line: 0, units: 0..1 }, &quad)
        {
            self.selected = Some(Selected { page, sel });
        }
    }
}

fn font_row(ui: &mut Ui, family: &str, is_current: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, is_current, family));
    let mut color = ui.visuals().text_color();
    if is_current {
        ui.painter().rect_filled(rect, 6, theme::palette(ui).primary);
        color = theme::palette(ui).on_primary;
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 6, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let at = rect.left_center() + vec2(9.0, 0.0);
    ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())).text(at, Align2::LEFT_CENTER, family, FontId::proportional(13.5), color);
    r.clicked()
}

#[cfg(test)]
mod tests {
    use super::is_from;

    #[test]
    fn the_family_of_a_font_is_recognized() {
        for (font, family) in [
            ("Arial-BoldMT", "Arial"),
            ("ArialMT", "Arial"),
            ("Georgia", "Georgia"),
            ("TimesNewRomanPS-BoldMT", "Times New Roman"),
            ("TimesNewRomanPSMT", "Times New Roman"),
        ] {
            assert!(is_from(font, family), "{font} {family}");
        }
        assert!(!is_from("ArialNarrow", "Arial"));
        assert!(!is_from("Arial-BoldMT", "Arial Black"));
    }
}
