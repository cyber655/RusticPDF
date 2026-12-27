//! The window "About RusticPDF": the version, updates and who made it.

use super::{App, theme, website};
use eframe::egui::{self, OpenUrl, TextureHandle, Ui, ViewportCommand};

pub(super) struct About {
    icon: TextureHandle,
}

const ICON: f32 = 72.0;

fn load_icon(ctx: &egui::Context) -> TextureHandle {
    let icon = image::load_from_memory(include_bytes!("../../assets/icon.png")).expect("the icon is a valid PNG");
    // Sharp on screens with two pixels per point.
    let px = 2 * ICON as u32;
    let icon = icon.resize_exact(px, px, image::imageops::FilterType::Lanczos3).to_rgba8();
    let icon = egui::ColorImage::from_rgba_unmultiplied([px as usize; 2], &icon);
    ctx.load_texture("about-icon", icon, egui::TextureOptions::LINEAR)
}

impl App {
    pub(super) fn open_about(&mut self) {
        // Or typing would go on behind the window.
        self.finish_edits();
        self.ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.settings_open = false;
        if self.about.is_none() {
            self.about = Some(About { icon: load_icon(&self.ctx) });
        }
    }

    pub(super) fn about_window(&mut self) {
        let Some(about) = &self.about else { return };
        // One question at a time.
        if self.confirm.is_some() {
            return;
        }
        let icon = about.icon.clone();
        let modal = egui::Modal::new(egui::Id::unique("about")).frame(theme::dialog(&self.ctx)).show(&self.ctx.clone(), |ui| {
            ui.set_width(390.0);
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                ui.add(egui::Image::new(&icon).fit_to_exact_size(egui::Vec2::splat(ICON)));
                ui.label(theme::title("RusticPDF", 22.0).color(theme::palette(ui).strong));
                ui.weak(concat!("Version ", env!("CARGO_PKG_VERSION")));
                ui.add_space(4.0);
                self.update_status(ui);
                ui.add_space(10.0);
                advertisement(ui);
                ui.add_space(10.0);
                ui.hyperlink_to("Source code on GitHub", env!("CARGO_PKG_REPOSITORY"));
                ui.weak("© 2026 Tristan Ruecker · Apache License 2.0");
                ui.add_space(10.0);
                ui.button("Close").clicked()
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            self.about = None;
        }
    }
}

fn advertisement(ui: &mut Ui) {
    let frame = egui::Frame::new().fill(theme::palette(ui).field).corner_radius(10).inner_margin(egui::Margin::same(14));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical_centered(advertisement_text);
    });
}

fn advertisement_text(ui: &mut Ui) {
    ui.weak("By the makers of");
    website::link(ui, 24.0);
    ui.label("Interactive quarterly charts of the largest listed companies.");
    ui.add_space(4.0);
    if theme::primary(ui, "Explore the charts").on_hover_text(website::URL).clicked() {
        ui.ctx().open_url(OpenUrl::new_tab(website::URL));
    }
}
