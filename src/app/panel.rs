//! Properties of the selected element, with exact numbers.

use super::theme::{self, Side};
use super::{App, adjust::Placement};
use crate::geom::{Affine, Point, Quad};
use crate::scene::{Rgb, Selection};
use crate::shape::{Kind, Shape, stretch};
use eframe::egui::{self, Color32, DragValue, Id, Rect, Response, Ui};
use std::ops::RangeInclusive;

/// Width of the panel, and of what is left of it while it is folded away.
const OPEN_WIDTH: f32 = 264.0;
const FOLDED_WIDTH: f32 = 44.0;
/// How long it takes to fold it, in seconds.
const FOLD_TIME: f32 = 0.2;
/// Beside the button that folds it.
const MARGIN: i8 = 8;
const ENTER_WIDTH: f32 = 42.0;
/// Space for the letter at the left end of a field.
const LABEL_WIDTH: f32 = 20.0;

/// The number field with the keyboard focus.
pub struct Typing {
    /// Stays the same while the field changes between showing and typing.
    owner: Id,
    id: Id,
    /// Where the text is, and the whole field including the Enter button.
    text: Rect,
    field: Rect,
}

/// Top left corner of the element's bounding box as displayed, in points.
fn top_left(view: &Affine, quad: &Quad) -> Point {
    let v = quad.map(|p| view.apply(p));
    (v.iter().map(|p| p.0).fold(f64::MAX, f64::min), v.iter().map(|p| p.1).fold(f64::MAX, f64::min))
}

fn points(v: &mut f64) -> DragValue<'_> {
    DragValue::new(v).speed(0.25).max_decimals(2).update_while_editing(false)
}

/// For a size that can be chosen in this range. What already is smaller or
/// larger stays that way: the field would otherwise change it by itself.
fn size_points(v: &mut f64, range: RangeInclusive<f64>) -> DragValue<'_> {
    let range = range.start().min(*v)..=range.end().max(*v);
    points(v).range(range)
}

/// How much larger something gets. The arrow keys can go below zero.
fn factor(new: f64, old: f64) -> f64 {
    if new > 0.0 && old > 0.0 { new / old } else { 1.0 }
}

/// Colors in a PDF are the numbers on the screen, not amounts of light, for
/// which egui takes numbers with a fraction.
fn color_button(ui: &mut Ui, color: &mut Rgb) -> bool {
    let mut bytes = color.map(|v| (v * 255.0).round() as u8);
    let has_changed = ui
        .horizontal(|ui| {
            ui.spacing_mut().interact_size.x = 52.0;
            // The border of the color, which may be as dark as the panel.
            let border = theme::palette(ui).field_pressed;
            let widgets = &mut ui.visuals_mut().widgets;
            for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
                state.bg_fill = border;
            }
            let r = ui.color_edit_button_srgb(&mut bytes);
            let [r8, g8, b8] = bytes;
            ui.weak(format!("#{r8:02X}{g8:02X}{b8:02X}"));
            r.changed()
        })
        .inner;
    if has_changed {
        *color = bytes.map(|v| v as f32 / 255.0);
    }
    has_changed
}

/// Width of each of two fields that share a row.
fn pair_width(ui: &Ui) -> f32 {
    (ui.available_width() - ui.spacing().item_spacing.x) / 2.0
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(9.0);
    ui.label(egui::RichText::new(title).font(theme::medium(12.5)).color(theme::palette(ui).weak));
}

/// The title of the panel, beside the button that folds it away.
fn header(ui: &mut Ui, title: &str) {
    ui.horizontal(|ui| {
        // Not across the button while the panel is still narrow.
        let mut free = ui.clip_rect();
        free.max.x -= theme::HEIGHT + f32::from(MARGIN);
        ui.shrink_clip_rect(free);
        ui.label(theme::title(title, 16.0).color(theme::palette(ui).strong));
    });
}

impl App {
    pub(super) fn show_panel(&mut self, ui: &mut Ui) {
        self.number_has_keys = self.typing.is_some();
        self.finish_typing();
        if self.settings.read_mode && self.search.is_none() {
            // Nothing can be selected, so there is more room for the pages.
            self.panel_shown = None;
            return;
        }
        let shown = self.move_panel();
        let width = egui::lerp(FOLDED_WIDTH..=OPEN_WIDTH, shown);
        let margins = egui::Margin { left: MARGIN, right: MARGIN, top: MARGIN, bottom: 0 };
        let frame = egui::Frame::new().fill(theme::palette(ui).surface).inner_margin(margins);
        egui::Panel::right("properties").resizable(false).exact_size(width).frame(frame).show(ui, |ui| {
            let area = ui.max_rect();
            self.fold_button(ui, area);
            if shown > 0.0 {
                // Always as wide as in the open panel, or the text would wrap while it moves.
                let hidden = OPEN_WIDTH - width;
                let content = Rect::from_min_max(area.min + egui::vec2(6.0, 0.0), area.max + egui::vec2(hidden, 0.0));
                let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(content));
                inside.set_opacity(shown);
                self.panel_content(&mut inside);
            }
        });
    }

    /// Whether the panel is unfolded, by the user or only for the search.
    pub(super) fn is_panel_open(&self) -> bool {
        self.settings.panel_open || self.is_list_unfolded()
    }

    /// Whether the panel is just being folded away or back.
    pub(super) fn is_panel_moving(&self) -> bool {
        self.panel_shown.is_some_and(|shown| shown != f32::from(self.is_panel_open()))
    }

    /// Fold the panel a bit further, if it is not yet as it should be. Returns how
    /// much of it is visible, from 0 to 1.
    fn move_panel(&mut self) -> f32 {
        let target = f32::from(self.is_panel_open());
        let step = self.ctx.input(|i| i.stable_dt).min(0.1) / FOLD_TIME;
        let shown = self.panel_shown.map_or(target, |shown| shown + (target - shown).clamp(-step, step));
        let has_moved = self.panel_shown.replace(shown).is_some_and(|before| before != shown);
        if has_moved && self.is_list_unfolded() {
            self.follow_found();
        }
        if self.is_panel_moving() {
            self.ctx.request_repaint();
        }
        // Slow at both ends.
        egui::emath::easing::quadratic_in_out(shown)
    }

    /// At the top right corner, where it stays when the panel is folded away.
    fn fold_button(&mut self, ui: &mut Ui, panel: Rect) {
        let size = egui::Vec2::splat(theme::HEIGHT);
        let corner = Rect::from_min_size(panel.right_top() - egui::vec2(size.x, 0.0), size);
        let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(corner));
        let is_open = self.is_panel_open();
        let tip = if is_open { "Hide this panel" } else { "Show the properties" };
        if theme::fold_button(&mut corner, Side::Right, is_open, tip).clicked() {
            self.leave_panel_alone();
            self.settings.panel_open = !is_open;
            self.settings.save();
        }
    }

    fn panel_content(&mut self, ui: &mut Ui) {
        let selected = self.selected.clone();
        match (selected, self.placement()) {
            (Some(s), Some(p)) => {
                let title = match &s.sel {
                    _ if self.editor.is_some() => "Editing text",
                    Selection::Text { .. } => "Text",
                    Selection::Paragraph(_) => "Paragraph",
                    Selection::Picture(_) => "Picture",
                    Selection::Drawing(_) => self.shape().map_or("Shape", |s| s.name()),
                    Selection::Group(_) => "Selection",
                };
                header(ui, title);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_width(ui.available_width() - 6.0);
                    self.properties(ui, &s.sel, p);
                    if self.editor.is_some() {
                        self.typing_options(ui);
                    }
                    ui.add_space(14.0);
                });
            }
            // Also while a longer word is not found, or the panel would change with every letter.
            _ if self.has_found() || self.is_list_unfolded() || self.settings.read_mode => {
                header(ui, "Search results");
                self.found_list(ui);
            }
            // Would only appear for a moment when the search ends and the panel folds away.
            _ if !self.is_panel_open() => {}
            _ => {
                header(ui, "Nothing selected");
                ui.add_space(2.0);
                ui.weak("Click text, a picture, a line or a box on the page. Click text twice to type in it.");
                ui.add_space(6.0);
                ui.weak("Hold Shift and drag over the page to select everything there.");
            }
        }
    }

    /// Pressing the mouse anywhere else ends typing in a number field. This has
    /// to come first: the same press may select something else, and the number
    /// belongs to what was selected before.
    fn finish_typing(&mut self) {
        let (press, busy) = self.ctx.input(|i| {
            let p = &i.pointer;
            (p.any_pressed().then(|| p.interact_pos()), p.any_down() || p.any_released())
        });
        // Set again by the field itself if it still has the focus.
        if let Some(typing) = self.typing.take() {
            let hits = |area: Rect| press.is_none_or(|at| at.is_some_and(|p| area.contains(p)));
            if !hits(typing.text) {
                self.ctx.memory_mut(|m| m.surrender_focus(typing.id));
            }
            self.enter_shown = hits(typing.field).then_some(typing.owner);
        } else if !busy {
            // Not before the mouse is released: otherwise the field would be back
            // in the place of the button and take the click.
            self.enter_shown = None;
        }
    }

    /// A number field with a letter in front of the number. While typing it has
    /// an Enter button inside.
    fn number(&mut self, ui: &mut Ui, width: f32, label: &str, number: DragValue<'_>) -> Response {
        // In a space of its own, so that a long number cannot widen the panel.
        let (owner, field) = ui.allocate_space(egui::vec2(width, theme::HEIGHT));
        let with_button = self.enter_shown == Some(owner);
        let (mut text, mut enter) = (field, field.shrink(3.0));
        if with_button {
            text.max.x -= ENTER_WIDTH + 3.0;
            enter.min.x = text.max.x;
        }
        theme::paint_field(ui, field);
        if !label.is_empty() {
            let at = field.left_center() + egui::vec2(10.0, 0.0);
            let color = theme::palette(ui).weak;
            ui.painter().text(at, egui::Align2::LEFT_CENTER, label, theme::medium(12.5), color);
            text.min.x += LABEL_WIDTH;
        }
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(text));
        inner.shrink_clip_rect(text.expand(1.0));
        inner.spacing_mut().button_padding.x = 4.0;
        // The background and the frame go around everything in the field.
        let visuals = inner.visuals_mut();
        visuals.text_edit_bg_color = Some(Color32::TRANSPARENT);
        visuals.selection.stroke.width = 0.0;
        let widgets = &mut visuals.widgets;
        for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
            state.weak_bg_fill = Color32::TRANSPARENT;
        }
        let r = inner.add_sized(text.size(), number);
        if r.has_focus() {
            self.typing = Some(Typing { owner, id: r.id, text: r.rect, field });
        }
        if with_button {
            let label = egui::RichText::new("Enter").size(11.5).color(theme::palette(ui).on_primary);
            let button = egui::Button::new(label).fill(theme::palette(ui).primary).corner_radius(5).small().min_size(enter.size());
            let mut inner = ui.new_child(egui::UiBuilder::new().id_salt((owner, "enter")).max_rect(enter));
            inner.spacing_mut().button_padding.x = 0.0;
            // A mouse press has already applied the number; this is for screen readers.
            if inner.add_sized(enter.size(), button).on_hover_text("Apply the number").clicked() {
                self.ctx.memory_mut(|m| m.surrender_focus(r.id));
            }
        }
        if with_button || r.has_focus() {
            theme::paint_focus(ui, field);
        }
        r
    }

    /// A typed number is complete at once, a dragged one when the mouse is released.
    fn finish_typed(&mut self, r: &Response) {
        if r.changed() && !r.dragged() {
            self.finish_adjust();
        }
    }

    fn spacing_field(&mut self, ui: &mut Ui, spacing: f64) {
        section(ui, "Line spacing");
        let mut new = spacing;
        // A paragraph with larger gaps would no longer be recognized as one.
        let field = DragValue::new(&mut new)
            .range(0.7..=2.5)
            .clamp_existing_to_range(false)
            .speed(0.01)
            .max_decimals(2)
            .update_while_editing(false);
        let r = self.number(ui, ui.available_width(), "", field);
        let r = r.on_hover_text("1.0 is normal, 2.0 is double. Drag sideways, or click to type a number");
        if r.changed() {
            self.set_line_spacing(new);
        }
        self.finish_typed(&r);
        let presets = [1.0, 1.15, 1.5, 2.0];
        let current = presets.iter().position(|p| (spacing - p).abs() < 0.005);
        if let Some(i) = theme::segments(ui, &["1.0", "1.15", "1.5", "2.0"], current) {
            self.set_line_spacing(presets[i]);
        }
    }

    fn typing_options(&mut self, ui: &mut Ui) {
        ui.add_space(10.0);
        let tip = "Text and pictures below make way for new lines. What no longer fits goes to a new page.";
        if theme::checkbox(ui, &mut self.settings.make_room, "Move what is below down").on_hover_text(tip).changed() {
            self.settings.save();
        }
        ui.add_space(6.0);
        ui.weak("Mark letters to change the color or font of only them. Shift+Enter starts a new line, or a new item in a list. Enter or a click elsewhere finishes, Esc discards the changes.");
    }

    /// Color and font of the selected or edited text.
    fn look(&mut self, sel: &Selection) -> Option<(Rgb, String)> {
        if self.editor.is_some() {
            return self.typed_look();
        }
        if !sel.is_text() {
            return None;
        }
        let scene = self.selection_scene()?;
        let (line, units) = crate::flow::sample(&scene, &scene.parts(sel))?;
        let run = scene.run_of(line, &units);
        let color = self.pending_color().or(run.color).unwrap_or([0.0; 3]);
        Some((color, scene.fonts[run.font].name.clone()))
    }

    /// Size and colors of a line, box or other shape.
    fn shape_fields(&mut self, ui: &mut Ui, shape: &Shape) {
        let is_line = shape.kind == Kind::Line;
        section(ui, if is_line { "Length (pt)" } else { "Size (pt)" });
        let (mut width, mut height) = (shape.width, shape.height);
        ui.horizontal(|ui| {
            let field = pair_width(ui);
            let label = if is_line { "" } else { "W" };
            let mut fields = vec![self.number(ui, field, label, size_points(&mut width, 1.0..=20000.0))];
            if !is_line {
                fields.push(self.number(ui, field, "H", size_points(&mut height, 1.0..=20000.0)));
            }
            if fields.iter().any(Response::changed) {
                let factors = (factor(width, shape.width), if is_line { 1.0 } else { factor(height, shape.height) });
                // The upper left corner stays, as with the position.
                self.apply("Resize", stretch(&shape.quad(), factors, (0.0, 1.0)));
            }
            fields.iter().for_each(|r| self.finish_typed(r));
        });
        if let Some(old) = shape.thickness {
            section(ui, if is_line { "Thickness (pt)" } else { "Line thickness (pt)" });
            let mut new = old;
            let r = self.number(ui, pair_width(ui), "", size_points(&mut new, 0.1..=100.0).speed(0.05));
            if r.changed() {
                self.set_style("Thickness", |s| s.thickness = Some(new.max(0.0)));
            }
            self.finish_typed(&r);
        }
        // Lines are often thin boxes that are filled. Nobody needs to know.
        let is_area = shape.kind == Kind::Area;
        let colors = [(shape.fill, if is_area { "Fill color" } else { "Color" }), (shape.stroke, if is_area { "Line color" } else { "Color" })];
        for (i, (color, title)) in colors.into_iter().enumerate() {
            let Some(mut color) = color else { continue };
            if !is_area && i == 1 && shape.fill.is_some() {
                continue;
            }
            section(ui, title);
            ui.push_id(title, |ui| {
                if color_button(ui, &mut color) {
                    self.set_style("Change color", |s| {
                        if i == 0 || !is_area {
                            s.fill = Some(color);
                        }
                        if i == 1 || !is_area {
                            s.stroke = Some(color);
                        }
                    });
                }
            });
        }
    }

    fn properties(&mut self, ui: &mut Ui, sel: &Selection, p: Placement) {
        let Some(open) = &self.open else { return };
        let Some(page) = self.selected.as_ref().map(|s| s.page) else { return };
        let view = open.pdf.page_box(page).to_view();
        let Some(back) = view.invert() else { return };
        let is_text = sel.is_text();
        let shape = self.shape();

        ui.scope(|ui| {
            section(ui, "Rotation");
            let mut angle = p.angle;
            let field =
                DragValue::new(&mut angle).speed(0.1).max_decimals(2).suffix("°").update_while_editing(false);
            let r = self.number(ui, ui.available_width(), "", field);
            let r = r.on_hover_text("Drag sideways, or click to type an angle");
            if r.changed() {
                self.rotate_by(angle - p.angle);
            }
            self.finish_typed(&r);
            let steps = [-1.0, -0.1, 0.1, 1.0];
            if let Some(i) = theme::segments(ui, &["−1°", "−0.1°", "+0.1°", "+1°"], None) {
                self.rotate_by(steps[i]);
            }
            match theme::segments(ui, &["−90°", "0°", "+90°"], None) {
                Some(0) => self.rotate_by(-90.0),
                Some(1) => self.rotate_by(-p.angle),
                Some(_) => self.rotate_by(90.0),
                None => {}
            }

            section(ui, "Position (pt)");
            let (x, y) = top_left(&view, &p.quad);
            let (mut nx, mut ny) = (x, y);
            ui.horizontal(|ui| {
                let width = pair_width(ui);
                let rx = self.number(ui, width, "X", points(&mut nx));
                let ry = self.number(ui, width, "Y", points(&mut ny));
                if rx.changed() || ry.changed() {
                    let d = back.apply_vec((nx - x, ny - y));
                    self.apply("Move", Affine::translate(d.0, d.1));
                }
                self.finish_typed(&rx);
                self.finish_typed(&ry);
            });

            if let Some(shape) = shape {
                self.shape_fields(ui, &shape);
                ui.add_space(16.0);
                if theme::danger(ui, "Delete").clicked() {
                    self.delete_selected();
                }
                return;
            }

            section(ui, if is_text { "Font size (pt)" } else { "Size (pt)" });
            let anchor = p.quad[0];
            ui.horizontal(|ui| {
                let (mut size, mut height) = (p.size, p.height);
                let width = pair_width(ui);
                let mut fields = vec![];
                let label = if is_text { "" } else { "W" };
                fields.push((self.number(ui, width, label, size_points(&mut size, 0.5..=20000.0)), factor(size, p.size)));
                if !is_text {
                    let r = self.number(ui, width, "H", size_points(&mut height, 0.5..=20000.0));
                    fields.push((r, factor(height, p.height)));
                }
                for (r, k) in &fields {
                    if r.changed() {
                        self.apply("Resize", Affine::scale(*k, *k).around(anchor));
                    }
                    self.finish_typed(r);
                }
            });

            if let Some(spacing) = self.line_spacing() {
                self.spacing_field(ui, spacing);
            }

            if let Some((mut color, font)) = self.look(sel) {
                section(ui, "Color");
                if color_button(ui, &mut color) {
                    self.set_color(color);
                }
                section(ui, "Font");
                self.font_button(ui, &font);
                section(ui, "Mark");
                self.mark_buttons(ui, color);
            }

            ui.add_space(16.0);
            if theme::danger(ui, "Delete").clicked() {
                self.delete_selected();
            }
        });
    }
}
