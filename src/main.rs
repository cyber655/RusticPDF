#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use pdf_editor::app::{App, Settings};
use pdf_editor::pdfium::Engine;

fn main() -> eframe::Result {
    let engine = match Engine::start() {
        Ok(e) => e,
        Err(e) => {
            rfd::MessageDialog::new()
                .set_title("PDF Editor cannot start")
                .set_description(format!("{e:#}"))
                .set_level(rfd::MessageLevel::Error)
                .show();
            std::process::exit(1);
        }
    };
    let file = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("PDF Editor")
            .with_inner_size([1240.0, 860.0])
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "PDF Editor",
        options,
        Box::new(move |cc| {
            let mut app = App::new(&cc.egui_ctx, engine, Settings::load());
            if let Some(f) = file {
                app.open_path(&f);
            }
            Ok(Box::new(app))
        }),
    )
}
