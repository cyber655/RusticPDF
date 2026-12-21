//! Properties of the selected element, with exact numbers.

use super::{ACCENT, App, adjust::Placement};
use crate::geom::{Affine, Quad};
use crate::scene::Selection;
use crate::shape::{Kind, Shape, stretch};
use eframe::egui::{self, Align, Color32, DragValue, Id, Layout, Rect, Response, Ui};

const ENTER_WIDTH: f32 = 38.0;
const LABEL_WIDTH: f32 = 13.0;
const FIELD_HEIGHT: f32 = 24.0;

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
fn top_left(view: &Affine, quad: &Quad) -> (f64, f64) {
    let v = quad.map(|p| view.apply(p));
    (v.iter().map(|p| p.0).fold(f64::MAX, f64::min), v.iter().map(|p| p.1).fold(f64::MAX, f64::min))
}

fn points(v: &mut f64) -> DragValue<'_> {
    DragValue::new(v).speed(0.25).max_decimals(2).update_while_editing(false)
}

/// Colors in a PDF are the numbers on the screen, not amounts of light, for
/// which egui takes numbers with a fraction.
fn color_button(ui: &mut Ui, color: &mut [f32; 3]) -> bool {
    let mut bytes = color.map(|v| (v * 255.0).round() as u8);
    let has_changed = ui.color_edit_button_srgb(&mut bytes).changed();
    if has_changed {
        *color = bytes.map(|v| v as f32 / 255.0);
    }
    has_changed
}

/// Width of each of two labelled fields that share a row.
fn pair_width(ui: &Ui) -> f32 {
    (ui.available_width() - 2.0 * LABEL_WIDTH - 3.0 * ui.spacing().item_spacing.x) / 2.0
}

impl App {
    pub(super) fn show_panel(&mut self, ui: &mut Ui) {
        self.number_has_keys = self.typing.is_some();
        self.finish_typing();
        if !self.settings.panel_open {
            egui::Panel::right("properties_closed").resizable(false).exact_size(40.0).show(ui, |ui| {
                ui.add_space(8.0);
                self.header(ui, "");
            });
            return;
        }
        egui::Panel::right("properties").resizable(false).exact_size(264.0).show(ui, |ui| {
            ui.add_space(8.0);
            let selected = self.selected.clone();
            match (selected, self.placement()) {
                (Some(s), Some(p)) => {
                    let title = match &s.sel {
                        _ if self.editor.is_some() => "Editing text",
                        Selection::Text { .. } => "Text",
                        Selection::Paragraph(_) => "Paragraph",
                        Selection::Picture(_) => "Picture",
                        Selection::Drawing(_) => self.shape().map_or("Shape", |s| s.name()),
                    };
                    self.header(ui, title);
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        self.properties(ui, &s.sel, p);
                        if self.editor.is_some() {
                            self.typing_options(ui);
                        }
                    });
                }
                _ => {
                    self.header(ui, "Nothing selected");
                    ui.label("Click text, a picture, a line or a box on the page. Click text twice to type in it.");
                }
            }
        });
    }

    /// Title of the panel with the button that folds it away or back.
    fn header(&mut self, ui: &mut Ui, title: &str) {
        ui.horizontal(|ui| {
            if !title.is_empty() {
                ui.heading(title);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let open = self.settings.panel_open;
                let (icon, tip) = if open { ("»", "Hide this panel") } else { ("«", "Show the properties") };
                if ui.button(icon).on_hover_text(tip).clicked() {
                    self.settings.panel_open = !open;
                    self.settings.save();
                }
            });
        });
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

    /// A number field. While typing it has an Enter button inside.
    fn number(&mut self, ui: &mut Ui, width: f32, number: DragValue<'_>) -> Response {
        // In a space of its own, so that a long number cannot widen the panel.
        let (owner, field) = ui.allocate_space(egui::vec2(width, FIELD_HEIGHT));
        let with_button = self.enter_shown == Some(owner);
        let (mut text, mut enter) = (field, field.shrink(2.0));
        if with_button {
            text.max.x -= ENTER_WIDTH;
            enter.min.x = text.max.x;
            let visuals = ui.visuals();
            ui.painter().rect_filled(field, visuals.widgets.inactive.corner_radius, visuals.text_edit_bg_color());
        }
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(text));
        inner.shrink_clip_rect(text.expand(1.0));
        inner.spacing_mut().button_padding.x = 4.0;
        if with_button {
            // The frame goes around the button as well.
            inner.visuals_mut().selection.stroke.width = 0.0;
        }
        let r = inner.add_sized(text.size(), number);
        if r.has_focus() {
            self.typing = Some(Typing { owner, id: r.id, text: r.rect, field });
        }
        if with_button {
            let label = egui::RichText::new("Enter").size(11.0).color(Color32::WHITE);
            let button = egui::Button::new(label).fill(ACCENT).small().min_size(enter.size());
            let mut inner = ui.new_child(egui::UiBuilder::new().id_salt((owner, "enter")).max_rect(enter));
            inner.spacing_mut().button_padding.x = 0.0;
            // A mouse press has already applied the number; this is for screen readers.
            if inner.add_sized(enter.size(), button).on_hover_text("Apply the number").clicked() {
                self.ctx.memory_mut(|m| m.surrender_focus(r.id));
            }
            let radius = ui.visuals().widgets.inactive.corner_radius;
            ui.painter().rect_stroke(field, radius, (1.0, ACCENT), egui::StrokeKind::Inside);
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
        ui.add_space(6.0);
        ui.strong("Line spacing");
        let mut new = spacing;
        // A paragraph with larger gaps would no longer be recognized as one.
        let field = DragValue::new(&mut new)
            .range(0.7..=2.5)
            .clamp_existing_to_range(false)
            .speed(0.01)
            .max_decimals(2)
            .update_while_editing(false);
        let r = self.number(ui, ui.available_width(), field);
        let r = r.on_hover_text("1.0 is normal, 2.0 is double. Drag sideways, or click to type a number");
        if r.changed() {
            self.set_line_spacing(new);
        }
        self.finish_typed(&r);
        ui.columns(4, |c| {
            for (ui, preset) in c.iter_mut().zip([1.0, 1.15, 1.5, 2.0]) {
                let text = if preset == 1.15 { "1.15".into() } else { format!("{preset:.1}") };
                let b = egui::Button::selectable((spacing - preset).abs() < 0.005, text);
                if ui.add_sized([ui.available_width(), 22.0], b).clicked() {
                    self.set_line_spacing(preset);
                }
            }
        });
    }

    fn typing_options(&mut self, ui: &mut Ui) {
        ui.add_space(10.0);
        let tip = "Text and pictures below make way for new lines. What no longer fits goes to a new page.";
        if ui.checkbox(&mut self.settings.make_room, "Move what is below down").on_hover_text(tip).changed() {
            self.settings.save();
        }
        ui.add_space(6.0);
        ui.weak("Mark letters to color only them. Shift+Enter starts a new line, or a new item in a list. Enter or a click elsewhere finishes, Esc discards the changes.");
    }

    /// Color and font of the selected or edited text.
    fn look(&mut self, sel: &Selection) -> Option<([f32; 3], String)> {
        if self.editor.is_some() {
            return self.typed_look();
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
        ui.add_space(6.0);
        ui.strong(if is_line { "Length (pt)" } else { "Size (pt)" });
        let (mut width, mut height) = (shape.width, shape.height);
        ui.horizontal(|ui| {
            let field = pair_width(ui);
            let label = |ui: &mut Ui, text| {
                if !is_line {
                    ui.add_sized([LABEL_WIDTH, FIELD_HEIGHT], egui::Label::new(text));
                }
            };
            label(ui, "W");
            let mut fields = vec![self.number(ui, field, points(&mut width).range(1.0..=20000.0))];
            if !is_line {
                label(ui, "H");
                fields.push(self.number(ui, field, points(&mut height).range(1.0..=20000.0)));
            }
            if fields.iter().any(Response::changed) {
                let factors = (width / shape.width.max(1e-6), if is_line { 1.0 } else { height / shape.height.max(1e-6) });
                // The upper left corner stays, as with the position.
                self.apply("Resize", stretch(&shape.quad(), factors, (0.0, 1.0)));
            }
            fields.iter().for_each(|r| self.finish_typed(r));
        });
        if let Some(old) = shape.thickness {
            ui.add_space(6.0);
            ui.strong(if is_line { "Thickness (pt)" } else { "Line thickness (pt)" });
            let mut new = old;
            let r = self.number(ui, pair_width(ui), points(&mut new).range(0.1..=100.0).speed(0.05));
            if r.changed() {
                self.set_style("Thickness", |s| s.thickness = Some(new));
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
            ui.add_space(6.0);
            ui.strong(title);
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
            ui.add_space(6.0);
            ui.strong("Rotation");
            let mut angle = p.angle;
            let field =
                DragValue::new(&mut angle).speed(0.1).max_decimals(2).suffix("°").update_while_editing(false);
            let r = self.number(ui, ui.available_width(), field);
            let r = r.on_hover_text("Drag sideways, or click to type an angle");
            if r.changed() {
                self.rotate_by(angle - p.angle);
            }
            self.finish_typed(&r);
            ui.columns(4, |c| {
                for (ui, step) in c.iter_mut().zip([-1.0, -0.1, 0.1, 1.0]) {
                    let b = egui::Button::new(format!("{step:+}°").replace('-', "−"));
                    if ui.add_sized([ui.available_width(), 22.0], b).clicked() {
                        self.rotate_by(step);
                    }
                }
            });
            ui.columns(3, |c| {
                let quarter = |ui: &mut Ui, text| {
                    ui.add_sized([ui.available_width(), 22.0], egui::Button::new(text)).clicked()
                };
                if quarter(&mut c[0], "−90°") {
                    self.rotate_by(-90.0);
                }
                if quarter(&mut c[1], "0°") {
                    self.rotate_by(-p.angle);
                }
                if quarter(&mut c[2], "+90°") {
                    self.rotate_by(90.0);
                }
            });

            ui.add_space(6.0);
            ui.strong("Position (pt)");
            let (x, y) = top_left(&view, &p.quad);
            let (mut nx, mut ny) = (x, y);
            ui.horizontal(|ui| {
                let width = pair_width(ui);
                ui.add_sized([LABEL_WIDTH, FIELD_HEIGHT], egui::Label::new("X"));
                let rx = self.number(ui, width, points(&mut nx));
                ui.add_sized([LABEL_WIDTH, FIELD_HEIGHT], egui::Label::new("Y"));
                let ry = self.number(ui, width, points(&mut ny));
                if rx.changed() || ry.changed() {
                    let d = back.apply_vec((nx - x, ny - y));
                    self.apply("Move", Affine::translate(d.0, d.1));
                }
                self.finish_typed(&rx);
                self.finish_typed(&ry);
            });

            if let Some(shape) = shape {
                self.shape_fields(ui, &shape);
                ui.add_space(10.0);
                if ui.button("Delete").clicked() {
                    self.delete_selected();
                }
                return;
            }

            ui.add_space(6.0);
            ui.strong(if is_text { "Font size (pt)" } else { "Size (pt)" });
            let anchor = p.quad[0];
            ui.horizontal(|ui| {
                let (mut size, mut height) = (p.size, p.height);
                let width = pair_width(ui);
                let mut fields = vec![];
                if !is_text {
                    ui.add_sized([LABEL_WIDTH, FIELD_HEIGHT], egui::Label::new("W"));
                }
                fields.push((self.number(ui, width, points(&mut size).range(0.5..=20000.0)), size / p.size.max(1e-6)));
                if !is_text {
                    ui.add_sized([LABEL_WIDTH, FIELD_HEIGHT], egui::Label::new("H"));
                    let r = self.number(ui, width, points(&mut height).range(0.5..=20000.0));
                    fields.push((r, height / p.height.max(1e-6)));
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
                ui.add_space(6.0);
                ui.strong("Color");
                ui.horizontal(|ui| {
                    if color_button(ui, &mut color) {
                        self.set_color(color);
                    }
                });
                ui.add_space(6.0);
                ui.strong("Font");
                ui.label(font);
            }

            ui.add_space(10.0);
            if ui.button("Delete").clicked() {
                self.delete_selected();
            }
        });
    }
}
