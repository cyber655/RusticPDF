//! The window "Settings", for what applies to the whole app. How pages are
//! edited is in the menu "Edit" instead.

use super::settings::{UNCERTAINTY_RANGE, USUAL_UNCERTAINTY};
use super::{App, theme};
use eframe::egui::{self, Align, Layout, RichText, ScrollArea, Ui, ViewportCommand};

enum Choice {
    Close,
    MakeDefault,
}

impl App {
    pub(super) fn open_settings(&mut self) {
        // Or typing would go on behind the window.
        self.finish_edits();
        self.ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.settings_open = true;
    }

    pub(super) fn settings_window(&mut self) {
        // One question at a time.
        if !self.settings_open || self.has_question() {
            return;
        }
        let modal = egui::Modal::new(egui::Id::unique("settings")).frame(theme::dialog(&self.ctx));
        let modal = modal.show(&self.ctx.clone(), |ui| {
            ui.set_width(380.0);
            self.all_settings(ui)
        });
        let choice = if modal.should_close() { Some(Choice::Close) } else { modal.inner };
        let Some(choice) = choice else { return };
        self.settings_open = false;
        if matches!(choice, Choice::MakeDefault) {
            self.become_default();
        }
    }

    fn all_settings(&mut self, ui: &mut Ui) -> Option<Choice> {
        ui.heading("Settings");
        ui.add_space(8.0);
        // The smallest window is not high enough for all of them.
        let height = ui.ctx().content_rect().height() - 160.0;
        let area = ScrollArea::vertical().max_height(height).auto_shrink([false, true]);
        let mut choice = area.show(ui, |ui| self.each_setting(ui)).inner;
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::primary(ui, "Close").clicked() {
                    choice = Some(Choice::Close);
                }
            });
        });
        choice
    }

    fn each_setting(&mut self, ui: &mut Ui) -> Option<Choice> {
        if theme::checkbox(ui, &mut self.settings.look_for_updates, "Check for updates once a day").changed() {
            self.settings.save();
        }
        ui.weak("Asks GitHub for the newest version. Nothing about your files is sent.");
        ui.add_space(10.0);
        if theme::checkbox(ui, &mut self.settings.show_recent, "Show recently opened files").changed() {
            self.settings.save();
            if !self.settings.show_recent {
                self.recent.clear();
            }
        }
        ui.weak("On the start page and in the menu “File”. Turning this off also clears the list.");
        ui.add_space(10.0);
        if theme::checkbox(ui, &mut self.settings.search_opens_panel, "Open the side panel for search results").changed() {
            self.settings.save();
        }
        ui.weak("If you have folded it away. It closes again when the search ends.");
        ui.add_space(10.0);
        self.scan_settings(ui);
        ui.add_space(10.0);
        let can_be_default = self.default_app.system.is_some();
        let button = ui.add_enabled(can_be_default, egui::Button::new("Make RusticPDF the default PDF app"));
        let button = button.on_disabled_hover_text("Only possible once RusticPDF is installed");
        button.clicked().then_some(Choice::MakeDefault)
    }

    fn scan_settings(&mut self, ui: &mut Ui) {
        if theme::checkbox(ui, &mut self.settings.reads_twice, "Read unclear words of scans twice").changed() {
            self.settings.save();
        }
        ui.weak("Finds more of the text in bad scans, but they take several times as long.");
        if !self.settings.reads_twice {
            return;
        }
        let p = theme::palette(ui);
        let is_slow = self.settings.uncertainty < USUAL_UNCERTAINTY;
        let slider = ui.scope(|ui| {
            if is_slow {
                ui.visuals_mut().override_text_color = Some(p.danger);
            }
            theme::percent_slider(ui, "Allowed uncertainty", &mut self.settings.uncertainty, UNCERTAINTY_RANGE)
        });
        let slider = slider.inner;
        // Not at every step on the way.
        if slider.drag_stopped() || slider.changed() && !slider.dragged() {
            self.settings.save();
        }
        ui.weak("A word is read again if the app is more unsure than this of one of its letters. The lower you set it, the longer it takes.");
        // Always there, or the slider would move while it is dragged.
        let warning = format!("Below {USUAL_UNCERTAINTY}\u{a0}%, it can take much longer. Below 10\u{a0}%, clear pages can even get worse.");
        ui.label(RichText::new(warning).color(if is_slow { p.danger } else { p.weak }));
    }
}
