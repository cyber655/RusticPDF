//! Numbers that can be typed: the page in view and the zoom in the toolbar, and the chosen place in the search.

use super::canvas::{MAX_ZOOM, MIN_ZOOM};
use super::{App, theme};
use eframe::egui::{self, Align2, Color32, Key, TextEdit, Ui, WidgetInfo, text_edit::TextEditState, vec2};

const DIGIT: f32 = 8.5;
const PADDING: f32 = 7.0;
/// Enough for the largest zoom.
const ZOOM_WIDTH: f32 = 60.0;

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Page,
    Zoom,
    Place,
}

/// The field with the keyboard focus, and what is typed in it.
pub struct Typed {
    field: Field,
    text: String,
}

impl Typed {
    /// It belongs to the search, and not to the toolbar.
    pub fn is_place(&self) -> bool {
        self.field == Field::Place
    }
}

/// Digits in the longest page number. Two at least, so that small files look alike.
fn digits(count: usize) -> usize {
    count.to_string().len().max(2)
}

/// How much wider the page number is than in a file with less than 100 pages.
pub fn extra_width(count: usize) -> f32 {
    // Once in the field, and once behind it.
    (digits(count) - 2) as f32 * 2.0 * DIGIT
}

/// As wide as the longest number, so that nothing moves while the number changes.
fn field_width(count: usize) -> f32 {
    digits(count) as f32 * DIGIT + 2.0 * PADDING
}

/// The index of a page or a place for what was typed. Numbers that are too small
/// or too large lead to the first or last one.
fn typed_index(typed: &str, count: usize) -> Option<usize> {
    let is_number = !typed.is_empty() && typed.bytes().all(|b| b.is_ascii_digit());
    // Only a number that is far too large cannot be read.
    is_number.then(|| typed.parse().unwrap_or(usize::MAX).clamp(1, count) - 1)
}

/// The zoom for a typed percentage.
fn zoom_factor(typed: &str) -> Option<f32> {
    let percent: f32 = typed.replace(',', ".").parse().ok()?;
    Some((percent / 100.0).clamp(MIN_ZOOM, MAX_ZOOM))
}

pub(super) fn mark_all(ui: &Ui, field: egui::Id, text: &str) {
    if let Some(mut state) = TextEditState::load(ui.ctx(), field) {
        state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(text)));
        state.store(ui.ctx(), field);
    }
}

impl App {
    /// "Page 3 of 9", "3 of 9" or just "3", from right to left. `typed` is from the frame before.
    pub(super) fn page_number(&mut self, ui: &mut Ui, with_count: bool, with_name: bool, typed: Option<&Typed>) {
        let Some(count) = self.open.as_ref().map(|o| o.pdf.pages().len()) else { return };
        let number = (self.canvas.current + 1).to_string();
        if with_count {
            ui.add_space(6.0);
            ui.weak(format!("of {count}"));
            ui.add_space(4.0);
        }
        let tip = format!("Page {number} of {count}. Type another number and press Enter to go there");
        let entered = self.toolbar_number(ui, Field::Page, field_width(count), &number, &tip, typed);
        if with_name {
            ui.add_space(4.0);
            ui.weak("Page");
        }
        let page = entered.and_then(|text| typed_index(&text, count));
        if let (Some(i), Some(open)) = (page, &self.open) {
            self.canvas.go_to = open.pdf.pages().get(i).copied();
        }
    }

    pub(super) fn zoom_number(&mut self, ui: &mut Ui, typed: Option<&Typed>) {
        let number = format!("{:.0}", self.canvas.zoom * 100.0);
        let tip = "Type a zoom in percent and press Enter";
        let entered = self.toolbar_number(ui, Field::Zoom, ZOOM_WIDTH, &number, tip, typed);
        // The number is rounded: Enter alone must not change the zoom a little.
        if let Some(zoom) = entered.filter(|text| *text != number).and_then(|text| zoom_factor(&text)) {
            self.canvas.zoom_by(zoom / self.canvas.zoom);
        }
    }

    /// Which of the found places is chosen. Returns the index of the one that was typed instead.
    pub(super) fn place_number(&mut self, ui: &mut Ui, chosen: Option<usize>, count: usize, typed: Option<&Typed>) -> Option<usize> {
        let number = chosen.map_or_else(String::new, |i| (i + 1).to_string());
        let tip = "Type another number and press Enter to go there";
        let entered = self.toolbar_number(ui, Field::Place, field_width(count), &number, tip, typed)?;
        typed_index(&entered, count)
    }

    /// A field that shows `number` until something else is typed. Returns that
    /// after Enter. Esc or a click elsewhere changes nothing.
    fn toolbar_number(&mut self, ui: &mut Ui, field: Field, width: f32, number: &str, tip: &str, typed: Option<&Typed>) -> Option<String> {
        let name = match field {
            Field::Page => "Page number",
            Field::Zoom => "Zoom",
            Field::Place => "Found place",
        };
        let shown = if field == Field::Zoom { format!("{number} %") } else { number.into() };
        let typed = typed.filter(|t| t.field == field);
        let mut text = typed.map_or_else(|| shown.clone(), |t| t.text.clone());

        let size = vec2(width, theme::HEIGHT);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        theme::paint_field(ui, rect);
        let mut inner = ui.new_child(egui::UiBuilder::new().id_salt(name).max_rect(rect));
        inner.visuals_mut().selection.stroke.width = 0.0;
        let edit = TextEdit::singleline(&mut text)
            .id_salt(name)
            .background_color(Color32::TRANSPARENT)
            .margin(vec2(4.0, 0.0))
            .align(Align2::CENTER_CENTER);
        let r = inner.add_sized(size, edit).on_hover_text(tip);
        r.widget_info(|| {
            let mut info = WidgetInfo::text_edit(true, &shown, &text, "");
            info.label = Some(name.into());
            info
        });

        if !r.has_focus() {
            let is_entered = typed.is_some() && ui.input(|i| i.key_pressed(Key::Enter));
            return is_entered.then_some(text);
        }
        theme::paint_focus(ui, rect);
        text.retain(|c| c.is_ascii_digit() || field == Field::Zoom && matches!(c, '.' | ','));
        if typed.is_none() {
            // Like a click on a page in the list: the keys are for this field now.
            self.finish_edits();
            self.sidebar.leave();
        }
        // The next digit replaces the old number.
        if typed.is_none() || r.clicked() && text == number {
            mark_all(ui, r.id, &text);
        }
        self.toolbar_typed = Some(Typed { field, text });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{typed_index, zoom_factor};

    #[test]
    fn typed_page_numbers_stay_inside_the_document() {
        assert_eq!(typed_index("20", 249), Some(19));
        assert_eq!(typed_index("0", 249), Some(0));
        assert_eq!(typed_index("250", 249), Some(248));
        assert_eq!(typed_index("99999999999999999999999", 249), Some(248));
        assert_eq!(typed_index("", 249), None);
    }

    #[test]
    fn typed_zooms_stay_inside_the_limits() {
        assert_eq!(zoom_factor("150"), Some(1.5));
        assert_eq!(zoom_factor("62,5"), Some(0.625));
        assert_eq!(zoom_factor("0"), Some(0.1));
        assert_eq!(zoom_factor("99999"), Some(16.0));
        assert_eq!(zoom_factor(""), None);
        assert_eq!(zoom_factor("1.2.3"), None);
    }
}
