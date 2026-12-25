#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use rusticpdf::app::{App, MIN_SIZE, Settings};
use rusticpdf::pdfium::Engine;

fn main() -> eframe::Result {
    let engine = match Engine::start() {
        Ok(e) => e,
        Err(e) => {
            rfd::MessageDialog::new()
                .set_title("RusticPDF cannot start")
                .set_description(format!("{e:#}"))
                .set_level(rfd::MessageLevel::Error)
                .show();
            std::process::exit(1);
        }
    };
    let file = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("the icon is a valid PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RusticPDF")
            .with_icon(icon)
            .with_inner_size([1240.0, 860.0])
            .with_min_inner_size(MIN_SIZE)
            .with_drag_and_drop(true),
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    rusticpdf::open_files::install();
    eframe::run_native(
        "RusticPDF",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "macos")]
            rusticpdf::snap::install();
            let mut app = App::new(&cc.egui_ctx, engine, Settings::load());
            if let Some(window) = cc.winit_window() {
                app.place_window(window.clone());
            }
            #[cfg(target_os = "macos")]
            {
                let (send, state) = app.connect_menu();
                let ctx = cc.egui_ctx.clone();
                rusticpdf::menu::install(move |command| {
                    // Fails only while the app is closing.
                    let _ = send.send(command);
                    ctx.request_repaint();
                }, state);
                let (files, ctx) = (app.connect_files(), cc.egui_ctx.clone());
                rusticpdf::open_files::connect(move |file| {
                    rusticpdf::menu::show_windows();
                    let _ = files.send(file);
                    ctx.request_repaint();
                });
            }
            app.look_for_updates_daily();
            app.offer_as_default();
            if let Some(f) = file {
                app.open_path(&f);
            }
            Ok(Box::new(app))
        }),
    )
}
