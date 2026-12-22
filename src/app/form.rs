//! Filling in the fields of a form right on the page.

use super::canvas::PlacedPage;
use super::search::on_screen;
use super::App;
use crate::form::{self, Field, Kind};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Key, Margin, Modifiers, PointerButton, Popup, PopupCloseBehavior, Pos2, Rect,
    ScrollArea, Stroke, StrokeKind, TextEdit, Ui,
};

const LIST_HEIGHT: f32 = 260.0;
const BLUE: Color32 = Color32::from_rgb(45, 110, 230);

/// The field that is being filled in.
pub(super) struct FormEditor {
    page: lopdf::ObjectId,
    field: Field,
    text: String,
    /// What it was before.
    old: String,
    /// The options to choose from are shown.
    is_open: bool,
    takes_focus: bool,
}

impl FormEditor {
    fn new(page: lopdf::ObjectId, field: Field) -> Option<FormEditor> {
        let (value, is_open) = match &field.kind {
            Kind::Text { value, .. } => (value.clone(), false),
            Kind::Choice { value, options, .. } => (value.clone(), !options.is_empty()),
            Kind::Tick { .. } => return None,
        };
        Some(FormEditor { page, field, text: value.clone(), old: value, is_open, takes_focus: true })
    }

    fn has_text(&self) -> bool {
        match self.field.kind {
            Kind::Choice { is_editable, .. } => is_editable,
            _ => true,
        }
    }

    pub(super) fn has_changed(&self) -> bool {
        self.text != self.old
    }
}

/// How typing in a field ends.
#[derive(PartialEq)]
enum End {
    Keep,
    /// Keep it and go on in the next field, or in the one before.
    Go(isize),
}

fn area_of(app: &App, page: PlacedPage, field: &Field) -> Rect {
    let Some(open) = &app.open else { return Rect::NOTHING };
    let to_view = open.pdf.page_box(page.id).to_view();
    Rect::from_points(&on_screen(&to_view, page.rect, app.canvas.zoom, &field.area.corners()))
}

impl App {
    fn fields_on(&self, page: PlacedPage) -> Vec<(Rect, Field)> {
        let fields = self.open.as_ref().map_or(vec![], |o| form::fields(&o.pdf, page.id));
        fields.into_iter().map(|f| (area_of(self, page, &f), f)).collect()
    }

    /// The field at a screen position. The last one is on top.
    pub(super) fn field_at(&self, pos: Pos2, visible: &[PlacedPage]) -> Option<(PlacedPage, Field)> {
        let page = visible.iter().find(|p| p.rect.contains(pos)).copied()?;
        let (_, field) = self.fields_on(page).into_iter().rfind(|(area, _)| area.contains(pos))?;
        Some((page, field))
    }

    /// Show the fields on the visible pages. Returns whether the pointer is on
    /// one, so that it is not for what is below.
    pub(super) fn show_form(&mut self, ui: &mut Ui, bg: &egui::Response, visible: &[PlacedPage]) -> bool {
        self.show_form_editor(ui, visible);
        let editing = self.form_editor.as_ref().map(|e| e.field.widget);
        for page in visible {
            for (area, field) in self.fields_on(*page) {
                if Some(field.widget) != editing {
                    ui.painter().rect_filled(area, 1.0, BLUE.gamma_multiply(0.12));
                }
            }
        }
        let pointer = bg.hover_pos().or(bg.interact_pointer_pos());
        let Some((page, field)) = pointer.and_then(|p| self.field_at(p, visible)) else { return false };
        let is_text = matches!(field.kind, Kind::Text { .. });
        ui.ctx().set_cursor_icon(if is_text { CursorIcon::Text } else { CursorIcon::PointingHand });
        ui.painter().rect_stroke(area_of(self, page, &field), 1.0, Stroke::new(1.0, BLUE), StrokeKind::Outside);
        if bg.clicked_by(PointerButton::Primary) {
            self.finish_edits();
            self.selected = None;
            if matches!(field.kind, Kind::Tick { .. }) {
                self.tick(&field);
            } else {
                self.form_editor = FormEditor::new(page.id, field);
            }
            ui.ctx().request_repaint();
        }
        true
    }

    fn tick(&mut self, field: &Field) {
        let Some(open) = &mut self.open else { return };
        if let Err(e) = form::tick(&mut open.pdf, field) {
            open.pdf.rollback();
            self.error(e);
            return;
        }
        open.pdf.commit_about("Tick a box", field.name.clone());
    }

    /// Write what was typed into the form.
    pub(super) fn finish_form(&mut self) {
        let Some(e) = self.form_editor.take().filter(FormEditor::has_changed) else { return };
        let Some(open) = &mut self.open else { return };
        if let Err(error) = form::fill(&mut open.pdf, &self.engine.std_widths, &e.field, &e.text) {
            open.pdf.rollback();
            self.error(error);
            return;
        }
        open.pdf.commit_about("Fill in a field", e.field.name);
    }

    fn show_form_editor(&mut self, ui: &mut Ui, visible: &[PlacedPage]) {
        let Some(e) = &self.form_editor else { return };
        let Some(page) = visible.iter().find(|p| p.id == e.page).copied() else { return };
        let area = area_of(self, page, &e.field);
        let zoom = self.canvas.zoom;
        let Some(e) = &mut self.form_editor else { return };
        let mut end = None;
        if e.has_text() {
            end = text_field(ui, area, zoom, e);
        }
        if e.is_open && option_list(ui, area, e) {
            end = Some(End::Keep);
        } else if !e.is_open && !e.has_text() {
            // Closed without choosing anything.
            end = Some(End::Keep);
        }
        let Some(end) = end else { return };
        let widget = e.field.widget;
        self.finish_form();
        if let End::Go(step) = end {
            let fields = self.fields_on(page);
            let fields: Vec<Field> = fields.into_iter().map(|(_, f)| f).filter(|f| matches!(f.kind, Kind::Text { .. })).collect();
            let next = fields.iter().position(|f| f.widget == widget).and_then(|i| i.checked_add_signed(step));
            if let Some(field) = next.and_then(|i| fields.get(i)) {
                let area = area_of(self, page, field);
                self.form_editor = FormEditor::new(page.id, field.clone());
                ui.scroll_to_rect(area.expand(40.0), None);
            }
            ui.ctx().request_repaint();
        }
    }
}

/// The text field in the place of the field on the page.
fn text_field(ui: &mut Ui, area: Rect, zoom: f32, e: &mut FormEditor) -> Option<End> {
    let (is_multiline, is_password, limit) = match e.field.kind {
        Kind::Text { is_multiline, is_password, max_len, .. } => (is_multiline, is_password, max_len),
        _ => (false, false, None),
    };
    let id = Id::unique(("form_field", e.field.widget));
    // Taken away, or the text field would take them as text or lose the keyboard.
    let mut end = None;
    if ui.memory(|m| m.has_focus(id)) {
        let pressed = |key, modifiers| ui.input_mut(|i| i.consume_key(modifiers, key));
        if pressed(Key::Tab, Modifiers::SHIFT) {
            end = Some(End::Go(-1));
        } else if pressed(Key::Tab, Modifiers::NONE) {
            end = Some(End::Go(1));
        } else if !is_multiline && pressed(Key::Enter, Modifiers::NONE) {
            end = Some(End::Keep);
        }
    }
    let size = if is_multiline { 12.0 * zoom } else { (area.height() * 0.7).min(14.0 * zoom) }.max(6.0);
    let field = if is_multiline { TextEdit::multiline(&mut e.text) } else { TextEdit::singleline(&mut e.text) };
    let field = field
        .id(id)
        .font(FontId::proportional(size))
        .text_color(Color32::BLACK)
        .password(is_password)
        .char_limit(limit.unwrap_or(usize::MAX))
        .align(if is_multiline { Align2::LEFT_TOP } else { Align2::LEFT_CENTER })
        .lock_focus(true)
        .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(3, 0)))
        .desired_width(area.width());
    // Like the page: also white in the dark mode.
    ui.painter().rect(area, 1.0, Color32::WHITE, Stroke::new(2.0, BLUE), StrokeKind::Outside);
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(area));
    inner.shrink_clip_rect(area);
    let visuals = inner.visuals_mut();
    visuals.text_cursor.stroke.color = Color32::BLACK;
    visuals.selection.bg_fill = BLUE.gamma_multiply(0.3);
    let r = inner.add_sized(area.size(), field);
    if std::mem::take(&mut e.takes_focus) {
        r.request_focus();
    } else if end.is_none() && !r.has_focus() && !(e.is_open && Popup::is_any_open(ui.ctx())) {
        // A click somewhere else.
        end = Some(End::Keep);
    }
    end
}

/// The options below the field. Returns true if one was chosen.
fn option_list(ui: &mut Ui, area: Rect, e: &mut FormEditor) -> bool {
    let Kind::Choice { options, .. } = &e.field.kind else { return false };
    let mut chosen = None;
    let popup = Popup::new(Id::unique("form_options"), ui.ctx().clone(), area, ui.layer_id())
        .open_bool(&mut e.is_open)
        .gap(3.0)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    popup.show(|ui| {
        ui.set_min_width(area.width().max(90.0));
        ScrollArea::vertical().max_height(LIST_HEIGHT).show(ui, |ui| {
            for (shown, _) in options {
                if ui.selectable_label(*shown == e.text, shown).clicked() {
                    chosen = Some(shown.clone());
                }
            }
        });
    });
    let Some(text) = chosen else { return false };
    e.text = text;
    true
}
