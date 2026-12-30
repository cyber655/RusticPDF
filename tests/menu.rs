//! Clicks the items in the menus of the app. macOS only allows menus on the main
//! thread, so this runs without the usual test harness.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{MainThreadMarker, sel};
    use objc2_app_kit::{NSApplication, NSControlStateValueOn, NSMenu, NSMenuDelegate, NSMenuItem};
    use objc2_foundation::ns_string;
    use rusticpdf::app::commands::Command;
    use rusticpdf::app::{App, Settings};
    use rusticpdf::pdfium::Engine;
    use rusticpdf::scene::Granularity;
    use std::sync::mpsc::{Receiver, channel};

    /// The commands of all usable items, by clicking them.
    fn click_all(menu: &NSMenu, commands: &Receiver<Command>) -> Vec<Command> {
        menu.update();
        for i in 0..menu.numberOfItems() {
            let item = menu.itemAtIndex(i).unwrap();
            if item.isEnabled() && !item.isSeparatorItem() && item.submenu().is_none() {
                menu.performActionForItemAtIndex(i);
            }
        }
        commands.try_iter().collect()
    }

    pub fn main() {
        let mtm = MainThreadMarker::new().unwrap();
        let _app = NSApplication::sharedApplication(mtm);
        // Like the one of the windowing library.
        let (bar, app_menu, item) = (NSMenu::new(mtm), NSMenu::new(mtm), NSMenuItem::new(mtm));
        for (title, action) in [
            (ns_string!("About rusticpdf"), sel!(orderFrontStandardAboutPanel:)),
            (ns_string!("Quit rusticpdf"), sel!(terminate:)),
        ] {
            // SAFETY: both are methods of NSApplication.
            unsafe { app_menu.addItemWithTitle_action_keyEquivalent(title, Some(action), ns_string!("")) };
        }
        item.setSubmenu(Some(&app_menu));
        bar.addItem(&item);

        let ctx = eframe::egui::Context::default();
        let mut app = App::new(&ctx, Engine::start().unwrap(), Settings::default());
        let (_, state) = app.connect_menu();
        let (send, commands) = channel();
        rusticpdf::menu::extend(&bar, move |c| send.send(c).unwrap(), state, mtm);

        let menus: Vec<_> = bar.itemArray().iter().map(|i| i.submenu().unwrap()).collect();
        let names: Vec<String> = menus.iter().skip(1).map(|m| m.title().to_string()).collect();
        assert_eq!(names, ["File", "Edit", "View", "Help"]);
        assert_eq!(menus[0].itemArray().lastObject().unwrap().title().to_string(), "Quit RusticPDF");
        // Quitting must go through the app, or unsaved changes would be lost.
        let all = [Command::About, Command::CheckForUpdates, Command::Website, Command::Settings, Command::Quit];
        assert_eq!(click_all(&menus[0], &commands), all);
        // Without a file, there is nothing to save or edit.
        let start = [Command::New, Command::NewTab, Command::Open];
        assert_eq!(click_all(&menus[1], &commands), start);
        assert_eq!(click_all(&menus[2], &commands), [Command::MakeRoom]);
        let help = [Command::Website, Command::Repository, Command::CheckForUpdates];
        assert_eq!(click_all(&menus[4], &commands), help);
        let select = menus[2].itemWithTitle(ns_string!("Select Text By")).unwrap().submenu().unwrap();
        assert_eq!(click_all(&select, &commands).len(), 4);
        let on = |i| select.itemAtIndex(i).unwrap().state() == NSControlStateValueOn;
        assert_eq!([on(0), on(1), on(2), on(3)], [true, false, false, false]);

        // As macOS does it before the menu opens.
        let recent = menus[1].itemWithTitle(ns_string!("Open Recent")).unwrap().submenu().unwrap();
        let list_files = || recent.delegate().unwrap().menuNeedsUpdate(&recent);
        list_files();
        assert_eq!(recent.numberOfItems(), 1, "only says that there are none");
        assert_eq!(click_all(&recent, &commands), []);

        // With a file, everything can be used.
        app.open_path(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/chrome.pdf").as_ref());
        app.granularity = Granularity::Word;
        app.update_menu();
        let file = [Command::Close, Command::Save, Command::SaveAs, Command::SaveWithPassword, Command::Print];
        assert_eq!(click_all(&menus[1], &commands), [&start[..], &file].concat());
        let edit = [Command::Undo, Command::Redo, Command::Cut, Command::Copy, Command::Paste, Command::PasteMatching, Command::Delete, Command::Find];
        let pages = [Command::RecognizeText, Command::RotateLeft, Command::RotateRight];
        let edit = [&edit[..], &pages, &[Command::MakeRoom]].concat();
        assert_eq!(click_all(&menus[2], &commands), edit);
        assert_eq!(click_all(&menus[3], &commands), [Command::ZoomIn, Command::ZoomOut, Command::FitWidth, Command::ReadMode]);
        list_files();
        assert_eq!(recent.itemAtIndex(0).unwrap().title().to_string(), "chrome.pdf");
        assert_eq!(click_all(&recent, &commands), [Command::OpenRecent(0)]);
        select.update();
        assert_eq!([on(0), on(1), on(2), on(3)], [false, false, true, false]);
        println!("the menus work");
    }
}
