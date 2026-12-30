//! The menus and what they do. On a Mac they are at the top of the screen, see
//! `menu`. Elsewhere they are at the top of the window.

use super::updates::Reason;
use super::clipboard::{COPY, PASTE, PASTE_MATCHING};
use super::page_size::SizeEntry;
use super::{
    App, CLOSE, FIND, NEW, NEW_TAB, Next, OPEN, PRINT, READ_MODE, REDO, ROTATE_LEFT, ROTATE_RIGHT, SAVE, SAVE_AS, SETTINGS,
    UNDO, cmd, theme, website,
};
use crate::document::PageSize;
use crate::scene::Granularity;
use eframe::egui::{self, Event, Key, KeyboardShortcut, Modifiers, OpenUrl, Ui, ViewportCommand};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Command {
    About,
    CheckForUpdates,
    Website,
    Repository,
    Settings,
    Quit,
    /// A file with one empty page.
    New,
    NewTab,
    Open,
    /// One of the files opened last, by its place in the list.
    OpenRecent(usize),
    Close,
    Save,
    SaveAs,
    SaveWithPassword,
    Print,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    /// Text gets the look of the page.
    PasteMatching,
    Delete,
    Find,
    RecognizeText,
    /// After the page in view.
    AddPage(SizeEntry),
    RotateLeft,
    RotateRight,
    ZoomIn,
    ZoomOut,
    FitWidth,
    ReadMode,
    SelectBy(Granularity),
    MakeRoom,
}

pub enum Item {
    Entry(&'static str, Option<KeyboardShortcut>, Command),
    Menu(&'static str, Vec<Item>),
    /// A menu with the files opened last, which are in the `State`.
    RecentFiles(&'static str),
    Line,
}

/// In place of these files while there are none.
pub const NO_RECENT_FILES: &str = "No Recently Opened Files";

/// The entries at the top of the menu of the app, which only a Mac has.
/// Elsewhere they are under "File" and "Help".
pub fn app_menu() -> Vec<Item> {
    use Item::{Entry, Line};
    vec![
        Entry("About RusticPDF", None, Command::About),
        Entry("Check for Updates…", None, Command::CheckForUpdates),
        Entry("Visit detailed-charts.com", None, Command::Website),
        Line,
        Entry("Settings…", Some(SETTINGS), Command::Settings),
    ]
}

/// The menu bar. On a Mac, the menu of the app comes before these.
pub fn menus(mac: bool) -> Vec<(&'static str, Vec<Item>)> {
    use Item::{Entry, Line, Menu};
    let mut file = vec![
        Entry("New", Some(NEW), Command::New),
        Entry("New Tab", Some(NEW_TAB), Command::NewTab),
        Entry("Open…", Some(OPEN), Command::Open),
        Item::RecentFiles("Open Recent"),
        Entry("Close", Some(CLOSE), Command::Close),
        Line,
        Entry("Save", Some(SAVE), Command::Save),
        Entry("Save As…", Some(SAVE_AS), Command::SaveAs),
        Entry("Save With Password…", None, Command::SaveWithPassword),
        Line,
        Entry("Print…", Some(PRINT), Command::Print),
    ];
    let add_page = |name, size| Entry(name, None, Command::AddPage(size));
    let mut sizes = vec![add_page("Same Size as Current Page", SizeEntry::Size(PageSize::Same)), Line];
    sizes.extend(PageSize::PAPER.map(|(name, size)| add_page(name, SizeEntry::Size(size))));
    sizes.extend([Line, add_page("Custom Size…", SizeEntry::Custom)]);
    let select_by = vec![
        Entry("Paragraph", None, Command::SelectBy(Granularity::Paragraph)),
        Entry("Line", None, Command::SelectBy(Granularity::Line)),
        Entry("Word", None, Command::SelectBy(Granularity::Word)),
        Entry("Letter", None, Command::SelectBy(Granularity::Letter)),
    ];
    let edit = vec![
        Entry("Undo", Some(UNDO), Command::Undo),
        Entry("Redo", Some(REDO), Command::Redo),
        Line,
        Entry("Cut", Some(cmd(Key::X)), Command::Cut),
        Entry("Copy", Some(COPY), Command::Copy),
        Entry("Paste", Some(PASTE), Command::Paste),
        Entry("Paste and Match Style", Some(PASTE_MATCHING), Command::PasteMatching),
        Entry("Delete", None, Command::Delete),
        Line,
        Entry("Find…", Some(FIND), Command::Find),
        Entry("Recognize Text in Scans", None, Command::RecognizeText),
        Line,
        Menu("Add Empty Page", sizes),
        Entry("Rotate Page Left", Some(ROTATE_LEFT), Command::RotateLeft),
        Entry("Rotate Page Right", Some(ROTATE_RIGHT), Command::RotateRight),
        Line,
        Menu("Select Text By", select_by),
        Entry("Move What Is Below Down", None, Command::MakeRoom),
    ];
    let view = vec![
        Entry("Zoom In", Some(cmd(Key::Plus)), Command::ZoomIn),
        Entry("Zoom Out", Some(cmd(Key::Minus)), Command::ZoomOut),
        Entry("Fit Page Width", Some(cmd(Key::Num0)), Command::FitWidth),
        Line,
        Entry("Read Mode", Some(READ_MODE), Command::ReadMode),
    ];
    let mut help = vec![
        Entry("Visit detailed-charts.com", None, Command::Website),
        Entry("RusticPDF on GitHub", None, Command::Repository),
        Line,
        Entry("Check for Updates…", None, Command::CheckForUpdates),
    ];
    if !mac {
        let settings = Entry("Settings…", Some(SETTINGS), Command::Settings);
        file.extend([Line, settings, Line, Entry("Exit", None, Command::Quit)]);
        help.push(Entry("About RusticPDF", None, Command::About));
    }
    vec![("File", file), ("Edit", edit), ("View", view), ("Help", help)]
}

/// One of the files opened last.
#[derive(Clone, PartialEq, Debug)]
pub struct RecentFile {
    pub name: String,
    /// The whole path.
    pub place: String,
    pub is_missing: bool,
}

/// What the menus have to know about the app.
#[derive(Clone, PartialEq, Debug)]
pub struct State {
    has_file: bool,
    can_close: bool,
    /// A window with a question, "About" or "Settings" is open.
    busy: bool,
    /// It asks for a password, which many people paste.
    asks_for_password: bool,
    /// One recognition at a time.
    is_recognizing: bool,
    granularity: Granularity,
    make_room: bool,
    read_mode: bool,
    /// Without a file, they can be pasted as a new one.
    has_copied_pages: bool,
    /// The last one first.
    pub recent: Vec<RecentFile>,
}

impl State {
    pub fn allows(&self, command: Command) -> bool {
        use Command::*;
        match command {
            About | CheckForUpdates | Website | Repository => true,
            Paste if self.asks_for_password => true,
            Paste if self.has_copied_pages => !self.busy,
            // Not those that text fields need, too, such as "Paste".
            RecognizeText | AddPage(_) | RotateLeft | RotateRight | SelectBy(_) | MakeRoom if self.read_mode => false,
            Settings | Quit | New | NewTab | Open | SelectBy(_) | MakeRoom => !self.busy,
            OpenRecent(i) => !self.busy && self.recent.get(i).is_some_and(|f| !f.is_missing),
            Close => self.can_close && !self.busy,
            RecognizeText if self.is_recognizing => false,
            _ => self.has_file && !self.busy,
        }
    }

    /// Whether a setting is on; `None` for other entries.
    pub fn setting(&self, command: Command) -> Option<bool> {
        match command {
            Command::SelectBy(g) => Some(self.granularity == g),
            Command::MakeRoom => Some(self.make_room),
            Command::ReadMode => Some(self.read_mode),
            _ => None,
        }
    }
}

pub(super) struct Menu {
    commands: Receiver<Command>,
    state: Rc<RefCell<State>>,
}

impl App {
    /// The app follows the commands sent here and keeps the state up to date.
    pub fn connect_menu(&mut self) -> (Sender<Command>, Rc<RefCell<State>>) {
        let (send, commands) = channel();
        let state = Rc::new(RefCell::new(self.menu_state()));
        self.menu = Some(Menu { commands, state: state.clone() });
        (send, state)
    }

    fn menu_state(&self) -> State {
        State {
            has_file: self.open.is_some(),
            can_close: self.can_close(),
            busy: self.has_window(),
            asks_for_password: self.password_window.is_some(),
            is_recognizing: self.recognition.is_some(),
            granularity: self.granularity,
            make_room: self.settings.make_room,
            read_mode: self.settings.read_mode,
            has_copied_pages: self.copied_pages.is_some(),
            recent: self.recent_entries(),
        }
    }

    pub fn update_menu(&self) {
        if let Some(menu) = &self.menu {
            *menu.state.borrow_mut() = self.menu_state();
        }
    }

    pub(super) fn poll_menu(&mut self) {
        let sent = self.menu.iter().flat_map(|m| m.commands.try_iter());
        let commands: Vec<_> = self.chosen.take().into_iter().chain(sent).collect();
        for command in commands {
            if self.menu_state().allows(command) {
                self.follow(command);
            }
        }
    }

    /// The menus at the top of the window, for systems other than macOS.
    pub(super) fn menu_bar(&mut self, ui: &mut Ui) {
        let state = self.menu_state();
        let mut chosen = None;
        // No line below the tabs: the one in view, the menus and the toolbar are one surface.
        let panel = egui::Panel::top("menus").show_separator_line(!self.has_tabs_in_title_bar());
        panel.show(ui, |ui| {
            let entries = egui::menu::MenuConfig::new().style(theme::menu_style);
            egui::MenuBar::new().style(theme::menu_style).config(entries).ui(ui, |ui| {
                for (title, items) in menus(false) {
                    ui.menu_button(title, |ui| show_items(ui, &items, &state, &mut chosen));
                }
            });
        });
        if let Some(command) = chosen {
            if matches!(command, Command::Paste | Command::PasteMatching) {
                // The pointer is where the menu was, which says nothing.
                self.paste_next_at(None);
            }
            // In the next frame, before anything else gets its events.
            self.chosen = Some(command);
            self.ctx.request_repaint();
        }
    }

    fn follow(&mut self, command: Command) {
        match command {
            Command::About => self.open_about(),
            Command::CheckForUpdates => {
                self.open_about();
                self.look_for_updates(Reason::Asked);
            }
            Command::Website => self.ctx.open_url(OpenUrl::new_tab(website::URL)),
            Command::Repository => self.ctx.open_url(OpenUrl::new_tab(env!("CARGO_PKG_REPOSITORY"))),
            Command::Settings => self.open_settings(),
            Command::Quit => self.start(Next::Quit),
            Command::New => self.new_file(),
            Command::NewTab => self.new_tab(),
            Command::Open => self.open_dialog(),
            Command::OpenRecent(index) => self.open_recent(index),
            Command::Close => self.start(Next::Close(self.active)),
            Command::Save => _ = self.save(),
            Command::SaveAs => self.ask_how_to_save(),
            Command::SaveWithPassword => self.choose_password(),
            Command::Print => self.print(),
            // As if typed, because a text field with the cursor comes first.
            Command::Undo => self.press(Key::Z, Modifiers::COMMAND),
            Command::Redo => self.press(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT),
            Command::Delete => self.press(Key::Delete, Modifiers::NONE),
            Command::Cut => self.ctx.input_mut(|i| i.events.push(Event::Cut)),
            Command::Copy => self.ctx.input_mut(|i| i.events.push(Event::Copy)),
            Command::Find => self.start_search(),
            Command::RecognizeText => self.recognize_all(),
            Command::AddPage(size) => self.add_page_here(size),
            Command::RotateLeft => self.rotate_pages(-90),
            Command::RotateRight => self.rotate_pages(90),
            // The text comes back as an event.
            Command::Paste => self.ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            Command::PasteMatching => self.paste_matching(),
            Command::ZoomIn => self.canvas.zoom_by(1.25),
            Command::ZoomOut => self.canvas.zoom_by(0.8),
            Command::FitWidth => self.canvas.fit_width(),
            Command::ReadMode => self.set_read_mode(!self.settings.read_mode),
            Command::SelectBy(granularity) => self.set_granularity(granularity),
            Command::MakeRoom => {
                self.settings.make_room = !self.settings.make_room;
                self.settings.save();
            }
        }
    }

    fn press(&self, key: Key, modifiers: Modifiers) {
        let event = Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        self.ctx.input_mut(|i| i.events.push(event));
    }
}

fn show_items(ui: &mut Ui, items: &[Item], state: &State, chosen: &mut Option<Command>) {
    for item in items {
        match item {
            Item::Line => _ = ui.separator(),
            Item::Menu(title, items) => _ = ui.menu_button(*title, |ui| show_items(ui, items, state, chosen)),
            Item::RecentFiles(title) => _ = ui.menu_button(*title, |ui| show_recent_files(ui, state, chosen)),
            Item::Entry(title, shortcut, command) => {
                let clicked = ui.add_enabled_ui(state.allows(*command), |ui| match state.setting(*command) {
                    Some(on) if matches!(command, Command::SelectBy(_)) => ui.radio(on, *title).clicked(),
                    Some(mut on) => ui.checkbox(&mut on, *title).clicked(),
                    None => {
                        let mut button = egui::Button::new(*title);
                        if let Some(s) = shortcut {
                            button = button.shortcut_text(ui.ctx().format_shortcut(s));
                        }
                        ui.add(button).clicked()
                    }
                });
                if clicked.inner {
                    *chosen = Some(*command);
                    ui.close();
                }
            }
        }
    }
}

fn show_recent_files(ui: &mut Ui, state: &State, chosen: &mut Option<Command>) {
    if state.recent.is_empty() {
        ui.add_enabled(false, egui::Button::new(NO_RECENT_FILES));
    }
    for (i, file) in state.recent.iter().enumerate() {
        let command = Command::OpenRecent(i);
        let r = ui.add_enabled(state.allows(command), egui::Button::new(&file.name));
        if r.on_hover_text(&file.place).on_disabled_hover_text(&file.place).clicked() {
            *chosen = Some(command);
            ui.close();
        }
    }
}
