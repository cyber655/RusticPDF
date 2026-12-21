//! The link to https://www.detailed-charts.com, at the top right and in "About".

use eframe::egui::{self, Align, Color32, FontId, Layout, OpenUrl, Rect, Sense, Ui, WidgetInfo, pos2, vec2};

pub const URL: &str = "https://www.detailed-charts.com/";
const NAME: &str = "detailed-charts.com";
const ICON: f32 = 20.0;
const GAP: f32 = 6.0;
/// Narrower windows show just the icon.
const NAME_FROM: f32 = 1180.0;

/// Puts the link at the right end of a row and `rest` into the space left of it.
pub fn beside(ui: &mut Ui, rest: impl FnOnce(&mut Ui)) {
    let style = if ui.available_width() > NAME_FROM { LinkStyle::IconAndName } else { LinkStyle::IconOnly };
    // As high as a button, so that everything shares one center line.
    let height = ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y;
    let size = vec2(ui.available_width(), height);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().interact_size.y = height;
        link(ui, style, height);
        if style == LinkStyle::IconAndName {
            ui.add_space(4.0);
        }
        ui.with_layout(Layout::left_to_right(Align::Center), rest);
    });
}

#[derive(Clone, Copy, PartialEq)]
pub enum LinkStyle {
    IconAndName,
    IconOnly,
}

pub fn link(ui: &mut Ui, style: LinkStyle, height: f32) {
    // Black, or white on the dark background of the dark mode.
    let color = ui.visuals().strong_text_color();
    let name = (style == LinkStyle::IconAndName).then(|| ui.painter().layout_no_wrap(NAME.into(), FontId::proportional(13.0), color));
    let width = ICON + name.as_ref().map_or(0.0, |n| GAP + n.size().x);
    let (rect, r) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Link, true, NAME));
    icon(ui, Rect::from_center_size(pos2(rect.left() + ICON / 2.0, rect.center().y), vec2(ICON, ICON)));
    if let Some(n) = name {
        let at = pos2(rect.left() + ICON + GAP, rect.center().y - n.size().y / 2.0);
        if r.hovered() {
            let y = at.y + n.size().y;
            ui.painter().hline(at.x..=rect.right(), y, (1.0, color));
        }
        ui.painter().galley(at, n, color);
    }
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(URL);
    if r.clicked() {
        ui.ctx().open_url(OpenUrl::new_tab(URL));
    }
}

/// The same shapes as in `assets/detailed-charts.svg`, sharp at every size.
fn icon(ui: &Ui, rect: Rect) {
    let k = rect.width() / 80.0;
    let shape = |x: f32, y: f32, w: f32, h: f32, radius: f32, color| {
        let r = Rect::from_min_size(rect.min + vec2(x, y) * k, vec2(w, h) * k);
        ui.painter().rect_filled(r, radius * k, color);
    };
    shape(0.0, 0.0, 80.0, 80.0, 18.0, Color32::from_rgb(0x17, 0x20, 0x33));
    shape(18.85, 42.7, 10.8, 15.3, 3.6, Color32::from_rgb(0xa7, 0xf3, 0xd0));
    shape(34.6, 32.8, 10.8, 25.2, 3.6, Color32::from_rgb(0x6e, 0xe7, 0xb7));
    shape(50.35, 22.0, 10.8, 36.0, 3.6, Color32::from_rgb(0x34, 0xd3, 0x99));
}
