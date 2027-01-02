//! User interface.

mod about;
mod add;
mod adjust;
mod align;
mod area;
mod canvas;
mod clipboard;
pub mod commands;
pub mod default_app;
mod draw;
mod fonts;
mod form;
mod handwriting;
mod history;
pub mod install;
mod link_window;
mod links;
mod marks;
mod page_size;
mod panel;
mod password;
mod platform;
mod reading;
mod recent;
mod recognize;
mod save_as;
mod search;
mod settings;
mod settings_window;
mod sidebar;
mod tabs;
mod text_box;
mod textures;
mod theme;
mod toolbar_number;
pub mod updates;
mod website;
mod window;
#[cfg(windows)]
mod window_frame;

use crate::document::{MAX_UNDO, Pdf};
use crate::edit;
use crate::pdfium::{Engine, PasswordNeeded};
use crate::scene::{Granularity, Scene, Selection};
use adjust::Adjust;
use canvas::{CanvasState, Ending, TextEditor};
use eframe::egui::{self, Color32, Context, Key, KeyboardShortcut, Modifiers, Ui, ViewportCommand};
use lopdf::ObjectId;
pub use settings::Settings;
use sidebar::{SidebarState, count_of};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use tabs::Tab;
use textures::Textures;
pub use theme::ACCENT;
use theme::icons;
use updates::Updates;
pub use window::{MIN_SIZE, Screen, WindowPlace};

pub struct OpenFile {
    /// No other file has the same one, as long as the app runs.
    id: u64,
    pub pdf: Pdf,
    pub path: PathBuf,
    /// It was created here and never saved, so `path` is only a name for it.
    is_new: bool,
    opened: std::time::SystemTime,
    /// While its pictures are packed for a new file.
    saving: Option<save_as::Saving>,
    /// Whether it was said that the oldest changes can no longer be undone.
    knows_limit: bool,
}

impl OpenFile {
    fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Selected {
    pub page: ObjectId,
    pub sel: Selection,
}

/// What to do once unsaved changes are dealt with.
#[derive(Clone, Copy)]
enum Next {
    /// Close this tab.
    Close(usize),
    Quit,
    /// Continue with the version that was just installed.
    Restart,
}

#[derive(Clone, Copy, PartialEq)]
enum MessageKind {
    Hint,
    /// Shown with a check mark.
    Success,
    Error,
}

struct Message {
    text: String,
    kind: MessageKind,
    until: f64,
}

pub struct App {
    ctx: Context,
    engine: Engine,
    /// All tabs in their order. What belongs to the one in view is in the fields
    /// below instead, see `tabs`.
    tabs: Vec<Tab>,
    /// The tab in view.
    active: usize,
    /// Where the tabs are on the screen.
    tabs_area: egui::Rect,
    /// The window is being dragged by them, see `tabs`.
    is_window_dragged: bool,
    /// How many files were opened so far.
    opened_files: u64,
    /// Files that are opened as soon as no question is open.
    to_open: VecDeque<PathBuf>,
    pub open: Option<OpenFile>,
    textures: Textures,
    scenes: HashMap<ObjectId, (u64, Rc<Scene>)>,
    known_sides: text_box::KnownSides,
    pub selected: Option<Selected>,
    adjust: Option<Adjust>,
    editor: Option<TextEditor>,
    /// The next click on a page puts new text there.
    placing_text: bool,
    /// What is being written by hand. The mouse draws on the page until it is finished.
    handwriting: Option<handwriting::Handwriting>,
    pen: handwriting::Pen,
    /// The field of a form that is being filled in.
    form_editor: Option<form::FormEditor>,
    /// The next drag on a page draws something.
    drawing: Option<draw::Drawing>,
    /// While the field to find text is open.
    search: Option<search::Search>,
    /// While the text in scans is being recognized.
    recognition: Option<recognize::Recognition>,
    /// The numbers typed for that, such as "2-6".
    pages_to_scan: String,
    /// Whether the background of scans goes when their text is recognized.
    removes_background: bool,
    pub granularity: Granularity,
    canvas: CanvasState,
    sidebar: SidebarState,
    message: Option<Message>,
    confirm: Option<Next>,
    /// Tabs whose changes are not wanted, while there are questions about others.
    given_up: Vec<usize>,
    quitting: bool,
    title: String,
    settings: Settings,
    recent: recent::RecentFiles,
    /// The window of the app itself. Tests have none.
    window: Option<Arc<egui_winit::winit::window::Window>>,
    pub updates: Updates,
    pub default_app: default_app::DefaultApp,
    /// The window "About RusticPDF", while it is open.
    about: Option<about::About>,
    /// Whether the window "Settings" is open.
    settings_open: bool,
    /// The window that asks for a password, while it is open.
    password_window: Option<password::PasswordWindow>,
    /// The window that asks for the size of a new page, while it is open.
    size_window: Option<page_size::SizeWindow>,
    /// The window that asks where a link should lead, while it is open.
    link_window: Option<link_window::LinkWindow>,
    /// The window that asks how to save a file, while it is open.
    save_window: Option<save_as::SaveWindow>,
    /// The connection to the menus at the top of the screen.
    menu: Option<commands::Menu>,
    /// Files that somebody opens with the app while it runs.
    files: Option<Receiver<PathBuf>>,
    /// Whether the menus are in the window instead. Tests change it.
    pub menus_in_window: bool,
    /// What was chosen in them.
    chosen: Option<commands::Command>,
    /// Where a menu wants the next content to go instead of to the pointer.
    paste_target: Option<clipboard::Target>,
    /// Text that is pasted before this time gets the look of the page.
    matches_until: Option<f64>,
    copied_text: Option<clipboard::CopiedText>,
    copied_pages: Option<clipboard::CopiedPages>,
    copied_picture: Option<clipboard::CopiedPicture>,
    /// The number field being typed in.
    typing: Option<panel::Typing>,
    /// The same for the page number and the zoom in the toolbar, and for the place in the search.
    toolbar_typed: Option<toolbar_number::Typed>,
    /// What the list of fonts is searched for.
    font_search: String,
    /// How much of the panel at the right is unfolded, from 0 to 1. `None` shows it at
    /// once as it should be, without moving.
    panel_shown: Option<f32>,
    /// It got the keys pressed in this frame, even if that has just ended it.
    number_has_keys: bool,
    /// The number field that shows its Enter button.
    enter_shown: Option<egui::Id>,
    /// Shows the print dialog for a finished PDF with a title. Tests replace it.
    pub print_dialog: fn(&[u8], &str) -> anyhow::Result<()>,
    /// Asks where to save a file, starting in a folder with a name. Tests replace it.
    pub place_dialog: fn(Option<&Path>, &str) -> Option<PathBuf>,
    /// Whether there is something to paste. Tests replace it.
    pub can_paste: fn() -> bool,
    /// Reads the picture in the clipboard. Tests replace it.
    pub clipboard_picture: fn() -> Option<egui::ColorImage>,
}

/// The space below a message.
const MESSAGE_BOTTOM: f32 = 18.0;

/// The page of a new file: A4, in points.
const NEW_PAGE: (f64, f64) = (595.28, 841.89);

/// Tells why there are more pages than before.
fn new_pages_hint(added: usize) -> String {
    let pages = if added == 1 { "a new page".into() } else { format!("{added} new pages") };
    format!("Added {pages} because the content no longer fit")
}

fn place_dialog(folder: Option<&Path>, name: &str) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(name);
    if let Some(folder) = folder {
        dialog = dialog.set_directory(folder);
    }
    dialog.save_file()
}

/// The size of a file, for a message.
fn size_text(bytes: usize) -> String {
    let kilobytes = bytes as f64 / 1000.0;
    if kilobytes < 1000.0 { format!("{:.0} KB", kilobytes.max(1.0)) } else { format!("{:.1} MB", kilobytes / 1000.0) }
}

const fn cmd(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND, key)
}
const fn cmd_shift(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), key)
}
const NEW: KeyboardShortcut = cmd(Key::N);
const NEW_TAB: KeyboardShortcut = cmd(Key::T);
const OPEN: KeyboardShortcut = cmd(Key::O);
const CLOSE: KeyboardShortcut = cmd(Key::W);
const SAVE: KeyboardShortcut = cmd(Key::S);
const SAVE_AS: KeyboardShortcut = cmd_shift(Key::S);
const SETTINGS: KeyboardShortcut = cmd(Key::Comma);
const PRINT: KeyboardShortcut = cmd(Key::P);
/// ⌘P on a Mac, but many people are used to Ctrl from other systems.
const PRINT_CTRL: KeyboardShortcut = KeyboardShortcut::new(Modifiers::CTRL, Key::P);
const FIND: KeyboardShortcut = cmd(Key::F);
const READ_MODE: KeyboardShortcut = cmd(Key::E);
const ROTATE_LEFT: KeyboardShortcut = cmd(Key::L);
const ROTATE_RIGHT: KeyboardShortcut = cmd(Key::R);
const UNDO: KeyboardShortcut = cmd(Key::Z);
const REDO: KeyboardShortcut = cmd_shift(Key::Z);
/// What many people are used to from Windows.
const REDO_Y: KeyboardShortcut = cmd(Key::Y);

impl App {
    pub fn new(ctx: &Context, engine: Engine, settings: Settings) -> Self {
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        theme::install(ctx);
        Self {
            ctx: ctx.clone(),
            textures: Textures::new(engine.clone()),
            tabs: vec![Tab::empty(&engine)],
            engine,
            active: 0,
            tabs_area: egui::Rect::NOTHING,
            is_window_dragged: false,
            opened_files: 0,
            to_open: VecDeque::new(),
            open: None,
            scenes: HashMap::new(),
            known_sides: text_box::KnownSides::default(),
            selected: None,
            adjust: None,
            editor: None,
            placing_text: false,
            handwriting: None,
            pen: handwriting::Pen::default(),
            form_editor: None,
            drawing: None,
            search: None,
            recognition: None,
            pages_to_scan: String::new(),
            removes_background: false,
            granularity: settings.granularity,
            canvas: CanvasState::default(),
            sidebar: SidebarState::default(),
            message: None,
            confirm: None,
            given_up: vec![],
            quitting: false,
            title: String::new(),
            recent: recent::RecentFiles::load(settings.path_beside("recent.txt")),
            settings,
            window: None,
            updates: Updates::default(),
            default_app: default_app::DefaultApp::default(),
            about: None,
            settings_open: false,
            password_window: None,
            size_window: None,
            link_window: None,
            save_window: None,
            menu: None,
            files: None,
            menus_in_window: !cfg!(target_os = "macos"),
            chosen: None,
            paste_target: None,
            matches_until: None,
            copied_text: None,
            copied_pages: None,
            copied_picture: None,
            typing: None,
            toolbar_typed: None,
            font_search: String::new(),
            panel_shown: None,
            number_has_keys: false,
            enter_shown: None,
            print_dialog: crate::print::show_dialog,
            place_dialog,
            can_paste: platform::can_paste,
            clipboard_picture: platform::clipboard_picture,
        }
    }

    // ---- messages --------------------------------------------------------

    fn notify(&mut self, text: impl Into<String>) {
        let until = self.ctx.input(|i| i.time) + 4.0;
        self.message = Some(Message { text: text.into(), kind: MessageKind::Hint, until });
    }

    fn confirm_success(&mut self, text: impl Into<String>) {
        self.notify(text);
        if let Some(m) = &mut self.message {
            m.kind = MessageKind::Success;
        }
    }

    fn error(&mut self, e: anyhow::Error) {
        let text = format!("{e:#}");
        // Long ones take longer to read.
        let seconds = (4.0 + 0.04 * text.chars().count() as f64).min(12.0);
        let until = self.ctx.input(|i| i.time) + seconds;
        self.message = Some(Message { text, kind: MessageKind::Error, until });
    }

    pub fn message_text(&self) -> Option<&str> {
        self.message.as_ref().map(|m| &m.text[..])
    }

    // ---- document --------------------------------------------------------

    /// The interpreted page, rebuilt only when the page has changed.
    fn scene(&mut self, page: ObjectId) -> Option<Rc<Scene>> {
        let pdf = &self.open.as_ref()?.pdf;
        let version = pdf.version(page);
        if let Some((v, s)) = self.scenes.get(&page)
            && *v == version
        {
            return Some(s.clone());
        }
        let scene = Rc::new(Scene::build(pdf, page, &self.engine.std_widths));
        if self.scenes.len() > 12 {
            self.scenes.clear();
        }
        self.scenes.insert(page, (version, scene.clone()));
        Some(scene)
    }

    /// Create a file with one empty page. It gets its place when it is saved.
    pub fn new_file(&mut self) {
        // There is nothing to read in it.
        self.set_read_mode(false);
        match Pdf::blank(NEW_PAGE.0, NEW_PAGE.1) {
            Ok(pdf) => self.show_file(pdf, self.unused_name().into(), true),
            Err(e) => self.error(e),
        }
    }

    fn show_file(&mut self, pdf: Pdf, path: PathBuf, is_new: bool) {
        self.opened_files += 1;
        let opened = std::time::SystemTime::now();
        self.show_in_tab(OpenFile { id: self.opened_files, pdf, path, is_new, opened, saving: None, knows_limit: false });
        // An error may be about another file that was to be opened with this one.
        self.message.take_if(|m| m.kind != MessageKind::Error);
    }

    /// Open a file in a tab, or go to the one it is open in already. Asks for the
    /// password if it is protected.
    pub fn open_path(&mut self, path: &Path) {
        match self.tab_with(path) {
            Some(tab) => self.go_to_tab(tab),
            None => self.open_protected(path, None),
        }
    }

    /// Open several files, as soon as no question is open.
    pub fn open_files(&mut self, files: Vec<PathBuf>) {
        self.to_open.extend(files);
        self.ctx.request_repaint();
    }

    fn open_dialog(&mut self) {
        if let Some(files) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_files() {
            self.open_files(files);
        }
    }

    fn open_protected(&mut self, path: &Path, password: Option<&str>) {
        match Pdf::open_protected_path(path, password, &self.engine) {
            Ok(pdf) => {
                self.show_file(pdf, path.to_path_buf(), false);
                self.remember_file(path);
            }
            Err(e) if e.is::<PasswordNeeded>() => self.ask_for_password(path, password.is_some()),
            Err(e) => self.error(e),
        }
    }

    /// Commit whatever is still in progress.
    fn finish_edits(&mut self) {
        self.finish_adjust();
        self.finish_text_editor(Ending::Keep);
        self.finish_handwriting();
        self.cancel_drawing();
        self.finish_form();
    }

    /// Whether a window is open that has to be answered or closed first.
    fn has_window(&self) -> bool {
        self.has_urgent_window() || self.default_app.is_asking()
    }

    /// The same, but without the question at the start, which can wait.
    fn has_urgent_window(&self) -> bool {
        self.about.is_some() || self.settings_open || self.has_question()
    }

    /// Whether one of them asks about the file in view, or about one to be opened.
    fn has_question(&self) -> bool {
        let asks_for_file = self.confirm.is_some() || self.password_window.is_some() || self.save_window.is_some();
        asks_for_file || self.size_window.is_some() || self.link_window.is_some()
    }

    /// Whether there is a bar at the top of the pages for what is being added.
    fn has_bar(&self) -> bool {
        self.handwriting.is_some()
    }

    fn start(&mut self, next: Next) {
        self.finish_edits();
        self.given_up.clear();
        let is_saving = match next {
            Next::Close(tab) => self.is_saving(std::iter::once(tab)),
            Next::Quit | Next::Restart => self.is_saving(0..self.tabs.len()),
        };
        if is_saving {
            return self.notify("A file is still being saved. Wait for that, or cancel it first.");
        }
        self.ask_or_proceed(next);
    }

    /// Ask about the files with unsaved changes, one after the other.
    fn ask_or_proceed(&mut self, next: Next) {
        if let Some(tab) = self.unsaved_tab(next) {
            self.go_to_tab(tab);
            self.confirm = Some(next);
        } else {
            self.proceed(next);
        }
    }

    fn proceed(&mut self, next: Next) {
        match next {
            Next::Close(tab) => self.close_tab(tab),
            Next::Quit => {
                self.quitting = true;
                self.ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            Next::Restart => {
                // The new version looks for it before this one is closed.
                self.save_window();
                match self.start_new_version() {
                    Ok(()) => self.proceed(Next::Quit),
                    Err(e) => self.error(e.context("Could not restart. Please quit the app and open it again")),
                }
            }
        }
    }

    /// Returns true once the file is safely on disk.
    fn save(&mut self) -> bool {
        self.finish_edits();
        let Some(open) = &self.open else { return false };
        if open.is_new {
            return self.save_as();
        }
        let path = open.path.clone();
        self.save_to(&path)
    }

    /// Asks for the place. Returns true once the file is safely on disk.
    fn save_as(&mut self) -> bool {
        self.finish_edits();
        self.ask_for_place().is_some_and(|path| self.save_to(&path))
    }

    /// Where to save the file in view. `None` if that was canceled.
    fn ask_for_place(&self) -> Option<PathBuf> {
        let open = self.open.as_ref()?;
        let folder = open.path.parent().filter(|_| !open.is_new);
        let mut path = (self.place_dialog)(folder, &open.name())?;
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        Some(path)
    }

    pub fn save_to(&mut self, path: &Path) -> bool {
        self.finish_edits();
        self.write_to(path)
    }

    /// The same, without ending what is in progress in the tab in view.
    fn write_to(&mut self, path: &Path) -> bool {
        if self.tab_with(path).is_some_and(|tab| tab != self.active) {
            // Saving that one later would undo this.
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            self.error(anyhow::anyhow!("“{name}” is open in another tab. Close it first, or choose another name."));
            return false;
        }
        let Some(open) = &mut self.open else { return false };
        match open.pdf.save(path, &self.engine) {
            Ok(()) => {
                (open.path, open.is_new) = (path.to_path_buf(), false);
                let protection = if open.pdf.has_password() { " with a password" } else { "" };
                let mut text = format!("Saved “{}”{protection}", open.name());
                if let Some((now, before)) = open.pdf.packed_size() {
                    text += &format!(" with smaller pictures: {} instead of {}", size_text(now), size_text(before));
                }
                if std::mem::take(&mut open.pdf.was_restricted) {
                    text += ". The copy no longer has the original's access restrictions.";
                }
                self.notify(text);
                self.remember_file(path);
                true
            }
            Err(e) => {
                self.error(e);
                false
            }
        }
    }

    /// Print the document as it is on screen, including unsaved changes.
    pub fn print(&mut self) {
        self.finish_edits();
        let Some(open) = &self.open else { return };
        let result = open.pdf.to_bytes().and_then(|pdf| (self.print_dialog)(&pdf, &open.name()));
        if let Err(e) = result {
            self.error(e);
        }
    }

    pub fn undo(&mut self) {
        // Undo during a change cancels just that change.
        if self.editor.is_some() {
            let is_unchanged = self.is_text_unchanged();
            self.finish_text_editor(Ending::Discard);
            if !is_unchanged {
                return;
            }
        }
        if self.form_editor.take().is_some_and(|e| e.has_changed()) {
            return;
        }
        if self.undo_line() {
            return;
        }
        self.finish_adjust();
        let label = self.open.as_mut().and_then(|o| o.pdf.undo());
        self.after_history("Undid", label);
    }

    pub fn redo(&mut self) {
        self.finish_edits();
        let label = self.open.as_mut().and_then(|o| o.pdf.redo());
        self.after_history("Redid", label);
    }

    fn after_history(&mut self, verb: &str, label: Option<String>) {
        if let Some(l) = label {
            self.selected = None;
            self.forget_lost_pages();
            self.notify(format!("{verb}: {l}"));
        }
    }

    pub fn delete_selected(&mut self) {
        if self.editor.is_some() {
            // Undo brings back what was typed. New text just never existed.
            self.finish_text_editor(if self.is_new_text() { Ending::Discard } else { Ending::Keep });
        }
        self.finish_adjust();
        let Some(s) = self.selected.take() else { return };
        let Some(scene) = self.scene(s.page) else { return };
        let Some(open) = &mut self.open else { return };
        match edit::delete(&mut open.pdf, &scene, &s.sel) {
            Ok(()) => {
                let what = match s.sel {
                    Selection::Picture(_) => "Delete picture",
                    Selection::Drawing(_) => "Delete shape",
                    Selection::Group(_) => "Delete selection",
                    _ => "Delete text",
                };
                open.pdf.commit_about(what, history::subject(&scene, &s.sel));
            }
            Err(e) => {
                open.pdf.rollback();
                self.error(e);
            }
        }
    }

    /// Insert whole PDF files in front of page index `at`.
    pub fn insert_files(&mut self, paths: &[PathBuf], mut at: usize) {
        self.finish_edits();
        let mut added = vec![];
        let mut names = vec![];
        for path in paths {
            let other = Pdf::open_path(path, &self.engine);
            let Some(open) = &mut self.open else { return };
            match other {
                Ok(other) => {
                    let new = open.pdf.insert_document(&other, at);
                    at += new.len();
                    added.extend(new);
                    names.push(format!("“{}”", path.file_name().unwrap_or_default().to_string_lossy()));
                }
                Err(e) => self.error(e),
            }
        }
        let Some(open) = &mut self.open else { return };
        if added.is_empty() {
            return;
        }
        let pages = count_of(added.len());
        open.pdf.commit_about("Insert pages", format!("{pages} from {}", names.join(", ")));
        self.show_added(added);
        // Do not hide the error of a file that failed next to one that worked.
        if self.message.as_ref().is_none_or(|m| m.kind != MessageKind::Error) || names.len() == paths.len() {
            self.notify(format!("Added {pages} from {}", names.join(", ")));
        }
    }

    // ---- frame -----------------------------------------------------------

    fn dropped_files(&mut self) {
        let paths: Vec<PathBuf> =
            self.ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if paths.is_empty() {
            return;
        }
        let on_tabs = self.is_drop_on_tabs();
        let target = self.sidebar.file_target.take();
        let is_pdf = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        let (pdfs, others): (Vec<_>, Vec<_>) = paths.into_iter().partition(is_pdf);
        if !others.is_empty() {
            self.error(anyhow::anyhow!("Only PDF files can be added."));
        }
        if pdfs.is_empty() {
            return;
        }
        if self.open.is_none() || on_tabs || self.settings.read_mode {
            self.open_files(pdfs);
            return;
        }
        // Dropped next to the page list: insert after the page in view.
        let at = target.unwrap_or_else(|| self.current_index() + 1);
        self.insert_files(&pdfs, at);
    }

    pub fn current_index(&self) -> usize {
        self.canvas.current
    }

    fn shortcuts(&mut self) {
        if self.has_window() {
            return;
        }
        let ctx = self.ctx.clone();
        clipboard::accept_ctrl(&ctx);
        let hit = |s: &KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(s));
        // Longer shortcuts first: ⌘S would also match ⇧⌘S.
        // While typing, undo belongs to the text field, as long as there is something to take back.
        let in_text = self.editor.is_some() && !self.is_just_reopened();
        let typing = in_text || self.is_typing_search() || self.form_editor.is_some();
        let in_field = self.is_typing_search() || self.form_editor.as_ref().is_some_and(|e| e.has_changed());
        let has_typed = self.has_typed_text() || in_field;
        let (save_as, redo) = (hit(&SAVE_AS), !typing && (hit(&REDO) || hit(&REDO_Y)));
        let (save, undo, open) = (hit(&SAVE), !has_typed && hit(&UNDO), hit(&OPEN));
        let (new, new_tab, close) = (hit(&NEW), hit(&NEW_TAB), hit(&CLOSE));
        let print = hit(&PRINT) || hit(&PRINT_CTRL);
        let find = hit(&FIND);
        let settings = hit(&SETTINGS);
        let paste_matching = hit(&clipboard::PASTE_MATCHING);
        let (rotate_left, rotate_right) = (hit(&ROTATE_LEFT), hit(&ROTATE_RIGHT));
        let read_mode = hit(&READ_MODE);
        let zoom_in = hit(&cmd(Key::Plus)) || hit(&cmd(Key::Equals));
        let zoom_out = hit(&cmd(Key::Minus));
        let zoom_reset = hit(&cmd(Key::Num0));
        if save_as {
            self.ask_how_to_save();
        }
        if save {
            self.save();
        }
        if redo {
            self.redo();
        }
        if undo {
            self.undo();
        }
        if new {
            self.new_file();
        }
        if new_tab {
            self.new_tab();
        }
        if open {
            self.open_dialog();
        }
        if close && self.can_close() {
            self.start(Next::Close(self.active));
        }
        if let Some(tab) = self.tab_for_keys() {
            self.go_to_tab(tab);
        }
        if print {
            self.print();
        }
        if find {
            self.start_search();
        }
        if settings {
            self.open_settings();
        }
        if paste_matching {
            self.paste_matching();
        }
        if read_mode && self.open.is_some() {
            self.set_read_mode(!self.settings.read_mode);
        }
        let is_reading = self.settings.read_mode;
        if rotate_left && !is_reading {
            self.rotate_pages(-90);
        }
        if rotate_right && !is_reading {
            self.rotate_pages(90);
        }
        if zoom_in {
            self.canvas.zoom_by(1.25);
        }
        if zoom_out {
            self.canvas.zoom_by(0.8);
        }
        if zoom_reset {
            self.canvas.fit_width();
        }

        // Esc has already taken the focus from a number field at this point, but
        // it only cancels the number.
        let in_number = self.typing.is_some() || self.toolbar_typed.is_some();
        if self.form_editor.is_some() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.form_editor = None;
            }
            return;
        }
        if self.is_typing_search() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.close_search();
            }
            return;
        }
        // Pictures and pages cannot go into the text that is being typed, so they end that.
        if self.editor.is_some() && !in_number && (self.paste_picture() || self.paste_pages()) {
            return;
        }
        if self.ctx.egui_wants_keyboard_input() || self.editor.is_some() || in_number {
            return;
        }
        // On the start page there is nothing to read, but pages can be pasted as a new file.
        if self.settings.read_mode && self.open.is_some() {
            self.read_keys();
            return;
        }
        self.copy_or_paste();
        let key = |k| ctx.input(|i| i.key_pressed(k));
        let mods = self.ctx.input(|i| i.modifiers);
        if key(Key::Escape) {
            // The search closes last.
            if self.selected.is_none() && !self.placing_text && self.handwriting.is_none() && self.drawing.is_none() {
                self.close_search();
            }
            if std::mem::take(&mut self.placing_text) {
                self.message = None;
            }
            if !self.is_choosing_pen() {
                self.discard_handwriting();
            }
            self.cancel_drawing();
            self.selected = None;
        }
        if key(Key::Delete) || key(Key::Backspace) {
            if self.selected.is_some() {
                self.delete_selected();
            } else if self.sidebar.active {
                self.delete_pages();
            }
        }
        // Taken away, or the same key press would end typing again.
        if self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
            if self.handwriting.is_some() {
                self.finish_handwriting();
            } else {
                self.edit_selected_text();
            }
        }
        let Some(selected) = self.selected.clone() else { return };
        let step = if mods.alt { 0.1 } else if mods.shift { 10.0 } else { 1.0 };
        let axis = |plus, minus| (key(plus) as i32 - key(minus) as i32) as f64 * step;
        let (dx, dy) = (axis(Key::ArrowRight, Key::ArrowLeft), axis(Key::ArrowDown, Key::ArrowUp));
        if dx != 0.0 || dy != 0.0 {
            let Some(scene) = self.scene(selected.page) else { return };
            let Some(back) = scene.page_box.to_view().invert() else { return };
            let d = back.apply_vec((dx, dy));
            self.apply("Move", crate::geom::Affine::translate(d.0, d.1));
            let now = self.ctx.input(|i| i.time);
            if let Some(a) = &mut self.adjust {
                // A series of key presses is one undo step.
                a.hold_until = Some(now + 0.7);
            }
        }
    }

    /// How much text a click selects.
    fn granularity_choice(&mut self, ui: &mut Ui) {
        let choices = [
            (Granularity::Paragraph, "Paragraph"),
            (Granularity::Line, "Line"),
            (Granularity::Word, "Word"),
            (Granularity::Letter, "Letter"),
        ];
        let name = choices.iter().find(|(g, _)| *g == self.granularity).map_or("", |(_, name)| name);
        let mut chosen = self.granularity;
        let list = egui::ComboBox::from_id_salt("granularity").selected_text(name).width(90.0);
        let list = list.popup_style(theme::menu_style.into());
        let list = list.icon(|ui, rect, state, _| theme::paint_icon(ui, rect, icons::DOWN, 13.0, state.fg_stroke.color));
        let r = list.show_ui(ui, |ui| {
            for (g, name) in choices {
                ui.selectable_value(&mut chosen, g, name);
            }
        });
        r.response.on_hover_text("How much text a click selects");
        self.set_granularity(chosen);
    }

    fn set_granularity(&mut self, chosen: Granularity) {
        if chosen != self.granularity {
            self.finish_edits();
            self.granularity = chosen;
            self.settings.granularity = chosen;
            self.settings.save();
            self.selected = None;
        }
    }

    /// A small arrow next to "Save" with everything else about saving.
    fn save_menu(&mut self, ui: &mut Ui) {
        let button = theme::icon_button(ui, true, icons::DOWN, "More about saving").on_hover_text("Save as a copy or with a password");
        theme::menu(&button).show(|ui| {
            let save_as = egui::Button::new("Save as…").shortcut_text(ui.ctx().format_shortcut(&SAVE_AS));
            if ui.add(save_as).clicked() {
                self.ask_how_to_save();
            }
            let is_protected = self.open.as_ref().is_some_and(|o| o.pdf.has_password());
            let label = if is_protected { "Change or remove password…" } else { "Save with password…" };
            if ui.button(label).clicked() {
                self.choose_password();
            }
        });
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let tip = |s: &KeyboardShortcut| self.ctx.format_shortcut(s);
        let (open_tip, save_tip) = (tip(&OPEN), tip(&SAVE));
        let (print_tip, find_tip) = (tip(&PRINT), tip(&FIND));
        let (undo_tip, redo_tip) = (tip(&UNDO), tip(&REDO));
        let has_file = self.open.is_some();
        let dirty = self.open.as_ref().is_some_and(|o| o.is_new || o.pdf.is_dirty()) || self.adjust.is_some() || self.has_handwriting();
        let dirty = dirty || self.form_editor.as_ref().is_some_and(|e| e.has_changed());
        // Set again by the field itself if it still has the focus.
        let typed = self.toolbar_typed.take_if(|t| !t.is_place());
        // The smaller the window, the more names give way to icons, the least important ones first.
        let pages = self.open.as_ref().map_or(0, |o| o.pdf.pages().len());
        let width = ui.available_width() - toolbar_number::extra_width(pages);
        // Without the button for reading, first with its name and then without it.
        let (wide, width) = (width - 78.0, width - 30.0);
        let (show_label, show_all_names) = (wide > 1145.0, wide > 1045.0);
        let (show_names, show_count) = (wide > 925.0, width > 745.0);
        // The zoom can still be typed, and changed with the mouse and the keyboard.
        let show_zoom_buttons = width > 700.0;
        // Only files with many pages need this room, in the smallest windows.
        let show_add_name = width > 645.0;
        // It is also in the menu "File".
        let show_print = show_add_name;
        let is_reading = self.settings.read_mode;
        let button = |ui: &mut Ui, enabled: bool, icon: char, name: &str, tip: &str| {
            if show_names {
                return ui.add_enabled(enabled, theme::quiet((theme::icon(icon), name))).on_hover_text(tip);
            }
            theme::icon_button(ui, enabled, icon, name).on_hover_text(format!("{name}  {tip}"))
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding.x = 8.0;
            if button(ui, true, icons::OPEN, "Open…", &open_tip).clicked() {
                self.open_dialog();
            }
            ui.add_enabled_ui(has_file, |ui| {
                if button(ui, dirty, icons::SAVE, "Save", &save_tip).clicked() {
                    self.save();
                }
                self.save_menu(ui);
                if show_print && button(ui, true, icons::PRINT, "Print…", &print_tip).clicked() {
                    self.print();
                }
                divider(ui);
                self.read_button(ui, show_names);
                if !is_reading {
                    self.add_button(ui, show_add_name);
                }
                let history = self.open.as_ref().map(|o| &o.pdf);
                let undo = history.and_then(|p| p.undo_label()).map(|l| format!("Undo: {l}  {undo_tip}"));
                let redo = history.and_then(|p| p.redo_label()).map(|l| format!("Redo: {l}  {redo_tip}"));
                let step = |ui: &mut Ui, icon, name, tip: &Option<String>| {
                    let r = theme::icon_button(ui, tip.is_some(), icon, name);
                    r.on_hover_text(tip.clone().unwrap_or_default()).clicked()
                };
                if step(ui, icons::UNDO, "Undo", &undo) {
                    self.undo();
                }
                if step(ui, icons::REDO, "Redo", &redo) {
                    self.redo();
                }
                self.history_button(ui, show_all_names);
                if !is_reading {
                    divider(ui);
                    if show_label {
                        ui.add_space(6.0);
                        ui.weak("Select text by");
                        ui.add_space(6.0);
                    }
                    self.granularity_choice(ui);
                    ui.add_space(4.0);
                    self.scan_button(ui, show_names);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Stays on until the user zooms or clicks it again.
                    let fitting = has_file && self.canvas.fit;
                    let tip = if fitting { "Stop fitting the page width" } else { "Fit the page width and center the page" };
                    let icon = theme::icon(icons::FIT);
                    let fit = if show_all_names { theme::quiet((icon, "Fit")) } else { theme::quiet(icon) };
                    let fit = fit.selected(fitting).frame_when_inactive(fitting);
                    let fit = if show_all_names { ui.add(fit) } else { theme::icon_only(ui, true, fit, "Fit") };
                    if fit.on_hover_text(tip).clicked() {
                        if fitting {
                            self.canvas.fit = false;
                        } else {
                            self.canvas.fit_width();
                        }
                    }
                    ui.add_space(4.0);
                    let zoom_button = |ui: &mut Ui, icon, name| {
                        show_zoom_buttons && theme::icon_button(ui, true, icon, name).on_hover_text(name).clicked()
                    };
                    if zoom_button(ui, icons::PLUS, "Zoom in") {
                        self.canvas.zoom_by(1.25);
                    }
                    self.zoom_number(ui, typed.as_ref());
                    if zoom_button(ui, icons::MINUS, "Zoom out") {
                        self.canvas.zoom_by(0.8);
                    }
                    if has_file {
                        divider(ui);
                        self.page_number(ui, show_count, show_all_names, typed.as_ref());
                        divider(ui);
                        let find = theme::sketch_button(ui, true, theme::Sketch::Search, "Find");
                        if find.on_hover_text(format!("Find text  {find_tip}")).clicked() {
                            self.start_search();
                        }
                    }
                });
            });
        });
    }

    fn confirm_dialog(&mut self) {
        let Some(next) = self.confirm else { return };
        let name = self.open.as_ref().map(|o| o.name()).unwrap_or_default();
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::unique("unsaved")).frame(theme::dialog(&self.ctx));
        let modal = modal.show(&self.ctx.clone(), |ui| {
            ui.set_width(360.0);
            ui.heading(format!("Save changes to “{name}”?"));
            ui.weak("Your changes will be lost if you don't save them.");
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Don't save").clicked() {
                    choice = Some(1);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary(ui, "Save").clicked() {
                        choice = Some(0);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(2);
                    }
                });
            });
        });
        if modal.should_close() {
            choice = Some(2);
        }
        match choice {
            Some(0) => {
                self.confirm = None;
                if self.save() {
                    self.ask_or_proceed(next);
                }
            }
            Some(1) => {
                self.confirm = None;
                self.given_up.push(self.active);
                self.ask_or_proceed(next);
            }
            Some(_) => self.confirm = None,
            None => {}
        }
    }

    /// The distance to the bottom of the window for something that is above the
    /// message, if there is one.
    fn above_message(&self) -> f32 {
        let area = self.ctx.memory(|m| m.area_rect(egui::Id::unique("message")));
        let height = area.filter(|_| self.message.is_some()).map_or(0.0, |r| r.height() + 8.0);
        MESSAGE_BOTTOM + height
    }

    /// Say once per file that undo does not go back to the start any more. It waits for other messages.
    fn explain_limit(&mut self) {
        let Some(open) = self.open.as_mut().filter(|o| !o.knows_limit && o.pdf.history_is_cut()) else { return };
        if self.message.is_none() {
            open.knows_limit = true;
            self.notify(format!("You can undo the last {MAX_UNDO} changes. Older ones stay in the document."));
            self.ctx.request_repaint();
        }
    }

    fn show_message(&mut self, ui: &Ui) {
        let now = self.ctx.input(|i| i.time);
        let Some(m) = self.message.take_if(|m| m.until > now) else {
            self.message = None;
            return;
        };
        self.ctx.request_repaint_after_secs((m.until - now) as f32);
        let area = egui::Area::new(egui::Id::unique("message"))
            .order(egui::Order::Foreground)
            .sense(egui::Sense::click())
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -MESSAGE_BOTTOM]);
        let toast = theme::palette(ui).toast;
        let (fill, icon) = match m.kind {
            MessageKind::Error => (Color32::from_rgb(190, 44, 56), Some(icons::WARNING)),
            MessageKind::Hint => (toast, Some(icons::INFO)),
            MessageKind::Success => (toast, None),
        };
        let clicked = area
            .show(ui.ctx(), |ui| {
                theme::toast(fill).show(ui, |ui| {
                    ui.set_max_width(560.0);
                    ui.horizontal(|ui| {
                        if let Some(icon) = icon {
                            let (place, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                            theme::paint_icon(ui, place, icon, 18.0, Color32::from_white_alpha(200));
                        } else {
                            theme::check_mark(ui, Color32::WHITE, fill);
                        }
                        ui.add(egui::Label::new(egui::RichText::new(&m.text).color(Color32::WHITE)).wrap());
                    });
                });
            })
            .response
            .clicked();
        if !clicked {
            self.message = Some(m);
        }
    }

    fn update_title(&mut self) {
        let title = match &self.open {
            Some(o) if o.pdf.is_dirty() => format!("{} – edited", o.name()),
            Some(o) => o.name(),
            None => "RusticPDF".into(),
        };
        if title != self.title {
            self.ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// True when nothing is being drawn in the background (used by tests).
    pub fn is_idle(&self) -> bool {
        let in_background = self.is_reading() || self.recognition.is_some() || self.is_saving(0..self.tabs.len()) || !self.default_app.is_idle();
        self.textures.is_idle() && self.updates.is_idle() && self.recent.is_idle() && !in_background && !self.is_panel_moving()
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = self.ctx.clone();
        self.textures.poll(&ctx);
        self.poll_updates();
        self.poll_default_app();
        self.poll_menu();
        self.poll_files();
        self.update_recent_files();
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            self.finish_edits();
            self.given_up.clear();
            if self.unsaved_tab(Next::Quit).is_some() || self.is_saving(0..self.tabs.len()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.start(Next::Quit);
            }
        }
        self.shortcuts();

        // Nothing is above the title bar, not even the menus.
        let tabs_first = self.has_tabs_in_title_bar();
        if tabs_first {
            self.tab_bar(ui);
        }
        if self.menus_in_window {
            self.menu_bar(ui);
        }
        if !tabs_first {
            self.tab_bar(ui);
        }
        let frame = egui::Frame::new().fill(theme::palette(ui).surface).inner_margin(egui::Margin::symmetric(8, 8));
        egui::Panel::top("toolbar").frame(frame).show(ui, |ui| website::beside(ui, |ui| self.toolbar(ui)));
        self.update_bar(ui);
        self.update_recognition();
        self.update_saving();
        self.update_other_tabs();
        self.update_search();
        if self.open.is_some() {
            self.show_sidebar(ui);
            self.show_panel(ui);
        }
        // Darker than the panels, so that white pages stand out.
        let frame = egui::Frame::new().fill(theme::palette(ui).desk);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            if self.open.is_some() {
                self.show_canvas(ui);
            } else {
                self.show_welcome(ui);
            }
        });
        // After the panels: they decide where a dropped file goes.
        self.dropped_files();
        self.settle_adjust(&ctx);
        self.handwriting_bar();
        self.search_bar();
        self.recognition_bar();
        self.saving_bar();
        self.confirm_dialog();
        self.about_window();
        self.settings_window();
        self.show_password_window();
        self.page_size_window();
        self.show_link_window();
        self.show_save_window();
        self.default_app_window();
        self.show_message(ui);
        self.explain_limit();
        self.update_title();
        self.update_menu();
    }

    fn show_welcome(&mut self, ui: &mut Ui) {
        let hovering = self.ctx.input(|i| !i.raw.hovered_files.is_empty());
        ui.vertical_centered(|ui| {
            // Without the list, everything needs about 385 points.
            let (files, list_height) = self.recent_files_in(ui.available_height() - 385.0);
            ui.add_space(((ui.available_height() - 330.0 - list_height) * 0.45).max(16.0));
            welcome_picture(ui);
            ui.add_space(22.0);
            ui.label(theme::title(if hovering { "Drop to open" } else { "Drop a PDF here" }, 24.0).color(theme::palette(ui).strong));
            ui.weak("or choose one from your computer");
            ui.add_space(12.0);
            theme::centered_row(ui, "start", |ui| {
                if theme::primary(ui, "Open…").clicked() {
                    self.open_dialog();
                }
                if ui.button("Create blank document").on_hover_text(self.ctx.format_shortcut(&NEW)).clicked() {
                    self.new_file();
                }
            });
            self.recent_files(ui, files);
            ui.add_space((ui.available_height() - 57.0).max(20.0));
            let (line, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
            ui.painter().hline(line.x_range(), line.center().y, (1.0, theme::palette(ui).page_border));
            ui.add_space(5.0);
            theme::centered_row(ui, "about", |ui| self.update_settings(ui));
        });
        if hovering {
            let r = ui.max_rect().shrink(14.0);
            ui.painter().rect_stroke(r, 14, (2.0, theme::palette(ui).primary), egui::StrokeKind::Inside);
        }
    }

    /// The app opens the files sent here.
    pub fn connect_files(&mut self) -> Sender<PathBuf> {
        let (send, files) = channel();
        self.files = Some(files);
        send
    }

    fn poll_files(&mut self) {
        self.to_open.extend(self.files.iter().flat_map(|f| f.try_iter()));
        // One question at a time: a protected file asks for its password.
        while !self.has_question()
            && let Some(path) = self.to_open.pop_front()
        {
            self.open_path(&path);
        }
    }
}

/// Between the groups of the toolbar.
fn divider(ui: &mut Ui) {
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(1.0, 18.0), egui::Sense::hover());
    ui.painter().vline(rect.center().x, rect.y_range(), (1.0, theme::palette(ui).field_pressed));
    ui.add_space(6.0);
}

/// A page with a selected line: what this app is for.
fn welcome_picture(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(132.0, 154.0), egui::Sense::hover());
    let p = ui.painter();
    let palette = theme::palette(ui);
    p.rect(rect, 8, Color32::WHITE, (1.0, palette.page_border), egui::StrokeKind::Outside);
    let bar = |y: f32, width: f32, height: f32, color| {
        let at = rect.min + egui::vec2(20.0, y);
        let bar = egui::Rect::from_min_size(at, egui::vec2(width, height));
        p.rect_filled(bar, height / 2.0, color);
        bar
    };
    let gray = Color32::from_rgb(222, 222, 225);
    bar(22.0, 52.0, 9.0, Color32::from_rgb(24, 24, 27));
    let selected = bar(58.0, 92.0, 9.0, ACCENT).expand2(egui::vec2(9.0, 10.0));
    for (y, width) in [(94.0, 92.0), (109.0, 84.0), (124.0, 56.0)] {
        bar(y, width, 6.0, gray);
    }
    p.rect(selected, 0, ACCENT.gamma_multiply(0.1), (1.5, ACCENT), egui::StrokeKind::Middle);
    for corner in [selected.left_top(), selected.right_top(), selected.left_bottom(), selected.right_bottom()] {
        let grip = egui::Rect::from_center_size(corner, egui::Vec2::splat(8.0));
        p.rect(grip, 2, Color32::WHITE, (1.5, ACCENT), egui::StrokeKind::Middle);
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &Context, input: &mut egui::RawInput) {
        self.end_window_drag(input);
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.remember_window();
        self.show(ui);
        self.place_window_buttons(frame);
    }

    fn on_exit(&mut self) {
        self.save_window();
        #[cfg(not(target_os = "macos"))]
        crate::print::remove_copies();
    }
}
