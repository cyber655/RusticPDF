//! User interface.

mod about;
mod add;
mod adjust;
mod align;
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
mod marks;
mod page_size;
mod panel;
mod password;
mod platform;
mod recognize;
mod search;
mod settings;
mod sidebar;
mod text_box;
mod textures;
mod theme;
mod toolbar_number;
pub mod updates;
mod website;
mod window;

use crate::document::Pdf;
use crate::edit;
use crate::pdfium::{Engine, PasswordNeeded};
use crate::scene::{Granularity, Scene, Selection};
use adjust::Adjust;
use canvas::{CanvasState, Ending, TextEditor};
use eframe::egui::{self, Color32, Context, Key, KeyboardShortcut, Modifiers, Ui, ViewportCommand};
use lopdf::ObjectId;
pub use settings::Settings;
use sidebar::SidebarState;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use textures::Textures;
pub use theme::ACCENT;
use theme::icons;
use updates::Updates;
pub use window::{MIN_SIZE, Screen, WindowPlace};

pub struct OpenFile {
    pub pdf: Pdf,
    pub path: PathBuf,
    opened: std::time::SystemTime,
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
#[derive(Clone)]
enum Next {
    OpenDialog,
    Open(PathBuf),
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
    pub granularity: Granularity,
    canvas: CanvasState,
    sidebar: SidebarState,
    message: Option<Message>,
    confirm: Option<Next>,
    quitting: bool,
    title: String,
    settings: Settings,
    /// The window of the app itself. Tests have none.
    window: Option<Arc<egui_winit::winit::window::Window>>,
    pub updates: Updates,
    pub default_app: default_app::DefaultApp,
    /// The window "About RusticPDF", while it is open.
    about: Option<about::About>,
    /// The window that asks for a password, while it is open.
    password_window: Option<password::PasswordWindow>,
    /// The window that asks for the size of a new page, while it is open.
    size_window: Option<page_size::SizeWindow>,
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
    /// The number field being typed in.
    typing: Option<panel::Typing>,
    /// The same for the page number and the zoom in the toolbar.
    toolbar_typed: Option<toolbar_number::Typed>,
    /// What the list of fonts is searched for.
    font_search: String,
    /// It got the keys pressed in this frame, even if that has just ended it.
    number_has_keys: bool,
    /// The number field that shows its Enter button.
    enter_shown: Option<egui::Id>,
    /// Shows the print dialog for a finished PDF with a title. Tests replace it.
    pub print_dialog: fn(&[u8], &str) -> anyhow::Result<()>,
    /// Whether there is something to paste. Tests replace it.
    pub can_paste: fn() -> bool,
    /// Reads the picture in the clipboard. Tests replace it.
    pub clipboard_picture: fn() -> Option<egui::ColorImage>,
}

/// Tells why there are more pages than before.
fn new_pages_hint(added: usize) -> String {
    let pages = if added == 1 { "a new page".into() } else { format!("{added} new pages") };
    format!("Added {pages} because the content no longer fit")
}

const fn cmd(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND, key)
}
const fn cmd_shift(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), key)
}
const OPEN: KeyboardShortcut = cmd(Key::O);
const SAVE: KeyboardShortcut = cmd(Key::S);
const SAVE_AS: KeyboardShortcut = cmd_shift(Key::S);
const PRINT: KeyboardShortcut = cmd(Key::P);
/// ⌘P on a Mac, but many people are used to Ctrl from other systems.
const PRINT_CTRL: KeyboardShortcut = KeyboardShortcut::new(Modifiers::CTRL, Key::P);
const FIND: KeyboardShortcut = cmd(Key::F);
const ROTATE_LEFT: KeyboardShortcut = cmd(Key::L);
const ROTATE_RIGHT: KeyboardShortcut = cmd(Key::R);
const UNDO: KeyboardShortcut = cmd(Key::Z);
const REDO: KeyboardShortcut = cmd_shift(Key::Z);

impl App {
    pub fn new(ctx: &Context, engine: Engine, settings: Settings) -> Self {
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        theme::install(ctx);
        Self {
            ctx: ctx.clone(),
            textures: Textures::new(engine.clone()),
            engine,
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
            granularity: settings.granularity,
            canvas: CanvasState::default(),
            sidebar: SidebarState::default(),
            message: None,
            confirm: None,
            quitting: false,
            title: String::new(),
            settings,
            window: None,
            updates: Updates::default(),
            default_app: default_app::DefaultApp::default(),
            about: None,
            password_window: None,
            size_window: None,
            menu: None,
            files: None,
            menus_in_window: !cfg!(target_os = "macos"),
            chosen: None,
            paste_target: None,
            typing: None,
            toolbar_typed: None,
            font_search: String::new(),
            number_has_keys: false,
            enter_shown: None,
            print_dialog: crate::print::show_dialog,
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
        let until = self.ctx.input(|i| i.time) + 12.0;
        self.message = Some(Message { text: format!("{e:#}"), kind: MessageKind::Error, until });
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

    /// Asks for the password if the file is protected.
    pub fn open_path(&mut self, path: &Path) {
        self.open_protected(path, None);
    }

    fn open_protected(&mut self, path: &Path, password: Option<&str>) {
        match Pdf::open_protected_path(path, password, &self.engine) {
            Ok(pdf) => {
                self.textures.clear();
                self.scenes.clear();
                self.known_sides = text_box::KnownSides::default();
                (self.selected, self.adjust, self.editor) = (None, None, None);
                self.placing_text = false;
                (self.handwriting, self.password_window, self.size_window) = (None, None, None);
                (self.search, self.drawing, self.form_editor) = (None, None, None);
                self.recognition = None;
                self.canvas = CanvasState::default();
                self.sidebar = SidebarState::default();
                self.message = None;
                self.open = Some(OpenFile { pdf, path: path.to_path_buf(), opened: std::time::SystemTime::now() });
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
        self.confirm.is_some() || self.about.is_some() || self.password_window.is_some() || self.size_window.is_some()
    }

    /// Whether there is a bar at the top of the pages for what is being added.
    fn has_bar(&self) -> bool {
        self.handwriting.is_some()
    }

    fn start(&mut self, next: Next) {
        self.finish_edits();
        if self.open.as_ref().is_some_and(|o| o.pdf.is_dirty()) {
            self.confirm = Some(next);
        } else {
            self.proceed(next);
        }
    }

    fn proceed(&mut self, next: Next) {
        match next {
            Next::OpenDialog => {
                if let Some(p) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_file() {
                    self.open_path(&p);
                }
            }
            Next::Open(p) => self.open_path(&p),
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
        let Some(path) = self.open.as_ref().map(|o| o.path.clone()) else { return false };
        self.save_to(&path)
    }

    /// Asks for the place. Returns true once the file is safely on disk.
    fn save_as(&mut self) -> bool {
        self.finish_edits();
        let Some(open) = &self.open else { return false };
        let mut dialog = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(open.name());
        if let Some(dir) = open.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else { return false };
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        self.save_to(&path)
    }

    pub fn save_to(&mut self, path: &Path) -> bool {
        self.finish_edits();
        let Some(open) = &mut self.open else { return false };
        match open.pdf.save(path, &self.engine) {
            Ok(()) => {
                open.path = path.to_path_buf();
                let protection = if open.pdf.has_password() { " with a password" } else { "" };
                let mut text = format!("Saved “{}”{protection}", open.name());
                if std::mem::take(&mut open.pdf.was_restricted) {
                    text += ". The copy no longer has the original's access restrictions.";
                }
                self.notify(text);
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
            let is_unchanged = self.is_just_reopened();
            self.finish_text_editor(Ending::Discard);
            if !is_unchanged {
                return;
            }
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
        let n = added.len();
        let pages = if n == 1 { "1 page".into() } else { format!("{n} pages") };
        open.pdf.commit_about("Insert pages", format!("{pages} from {}", names.join(", ")));
        self.selected = None;
        self.canvas.go_to = Some(added[0]);
        self.sidebar.select(added);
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
        let target = self.sidebar.file_target.take();
        let is_pdf = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        let (pdfs, others): (Vec<_>, Vec<_>) = paths.into_iter().partition(is_pdf);
        if !others.is_empty() {
            self.error(anyhow::anyhow!("Only PDF files can be added."));
        }
        let Some(first) = pdfs.first() else { return };
        if self.open.is_none() {
            self.open_path(&first.clone());
            if self.open.is_some() && pdfs.len() > 1 {
                self.insert_files(&pdfs[1..], usize::MAX);
            }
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
        // While typing, undo belongs to the text field.
        let in_text = self.editor.is_some() && !self.is_just_reopened();
        let typing = in_text || self.is_typing_search() || self.form_editor.is_some();
        let (save_as, redo) = (hit(&SAVE_AS), !typing && hit(&REDO));
        let (save, undo, open) = (hit(&SAVE), !typing && hit(&UNDO), hit(&OPEN));
        let print = hit(&PRINT) || hit(&PRINT_CTRL);
        let find = hit(&FIND);
        let (rotate_left, rotate_right) = (hit(&ROTATE_LEFT), hit(&ROTATE_RIGHT));
        let zoom_in = hit(&cmd(Key::Plus)) || hit(&cmd(Key::Equals));
        let zoom_out = hit(&cmd(Key::Minus));
        let zoom_reset = hit(&cmd(Key::Num0));
        if save_as {
            self.save_as();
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
        if open {
            self.start(Next::OpenDialog);
        }
        if print {
            self.print();
        }
        if find {
            self.start_search();
        }
        if rotate_left {
            self.rotate_pages(-90);
        }
        if rotate_right {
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
        // A picture cannot go into the text that is being typed, so it ends that.
        if self.editor.is_some() && !in_number && self.paste_picture() {
            return;
        }
        if self.ctx.egui_wants_keyboard_input() || self.editor.is_some() || in_number {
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
                self.save_as();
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
        let dirty = self.open.as_ref().is_some_and(|o| o.pdf.is_dirty()) || self.adjust.is_some() || self.has_handwriting();
        let dirty = dirty || self.form_editor.as_ref().is_some_and(|e| e.has_changed());
        // Set again by the field itself if it still has the focus.
        let typed = self.toolbar_typed.take();
        // The smaller the window, the more names give way to icons, the least important ones first.
        let pages = self.open.as_ref().map_or(0, |o| o.pdf.pages().len());
        let width = ui.available_width() - toolbar_number::extra_width(pages);
        let (show_label, show_all_names) = (width > 1145.0, width > 1045.0);
        let (show_names, show_count) = (width > 925.0, width > 745.0);
        // The zoom can still be typed, and changed with the mouse and the keyboard.
        let show_zoom_buttons = width > 700.0;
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
                self.start(Next::OpenDialog);
            }
            ui.add_enabled_ui(has_file, |ui| {
                if button(ui, dirty, icons::SAVE, "Save", &save_tip).clicked() {
                    self.save();
                }
                self.save_menu(ui);
                if button(ui, true, icons::PRINT, "Print…", &print_tip).clicked() {
                    self.print();
                }
                divider(ui);
                self.add_button(ui);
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
                divider(ui);
                if show_label {
                    ui.add_space(6.0);
                    ui.weak("Select text by");
                    ui.add_space(6.0);
                }
                self.granularity_choice(ui);
                ui.add_space(4.0);
                self.scan_button(ui, show_names);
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
        let Some(next) = self.confirm.clone() else { return };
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
                    self.proceed(next);
                }
            }
            Some(1) => {
                self.confirm = None;
                self.proceed(next);
            }
            Some(_) => self.confirm = None,
            None => {}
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
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -18.0]);
        let toast = theme::palette(ui).toast;
        let (fill, icon) = match m.kind {
            MessageKind::Error => (Color32::from_rgb(190, 44, 56), Some(icons::WARNING)),
            MessageKind::Hint => (toast, Some(icons::INFO)),
            MessageKind::Success => (toast, None),
        };
        let clicked = area
            .show(ui.ctx(), |ui| {
                let frame = egui::Frame::new().fill(fill).corner_radius(10).inner_margin(egui::Margin::symmetric(14, 10));
                frame.show(ui, |ui| {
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
        let in_background = self.is_reading() || self.recognition.is_some() || !self.default_app.is_idle();
        self.textures.is_idle() && self.updates.is_idle() && !in_background
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = self.ctx.clone();
        self.textures.poll(&ctx);
        self.poll_updates();
        self.poll_default_app();
        self.poll_menu();
        self.poll_files();
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            self.finish_edits();
            if self.open.as_ref().is_some_and(|o| o.pdf.is_dirty()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.confirm = Some(Next::Quit);
            }
        }
        self.shortcuts();

        if self.menus_in_window {
            self.menu_bar(ui);
        }
        let frame = egui::Frame::new().fill(theme::palette(ui).surface).inner_margin(egui::Margin::symmetric(8, 8));
        egui::Panel::top("toolbar").frame(frame).show(ui, |ui| website::beside(ui, |ui| self.toolbar(ui)));
        self.update_bar(ui);
        self.update_recognition();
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
        self.confirm_dialog();
        self.about_window();
        self.show_password_window();
        self.page_size_window();
        self.default_app_window();
        self.show_message(ui);
        self.update_title();
        self.update_menu();
    }

    fn show_welcome(&mut self, ui: &mut Ui) {
        let hovering = self.ctx.input(|i| !i.raw.hovered_files.is_empty());
        ui.vertical_centered(|ui| {
            ui.add_space(((ui.available_height() - 330.0) * 0.45).max(16.0));
            welcome_picture(ui);
            ui.add_space(22.0);
            ui.label(theme::title(if hovering { "Drop to open" } else { "Drop a PDF here" }, 24.0).color(theme::palette(ui).strong));
            ui.weak("or choose one from your computer");
            ui.add_space(12.0);
            if theme::primary(ui, "Open…").clicked() {
                self.start(Next::OpenDialog);
            }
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

    /// Open a file the way the user would, asking about unsaved changes first.
    pub fn request_open(&mut self, path: PathBuf) {
        self.start(Next::Open(path));
    }

    /// The app opens the files sent here.
    pub fn connect_files(&mut self) -> Sender<PathBuf> {
        let (send, files) = channel();
        self.files = Some(files);
        send
    }

    /// Every file gets a window of its own, as on systems that start the app once
    /// per file.
    fn poll_files(&mut self) {
        let files: Vec<PathBuf> = self.files.iter().flat_map(|f| f.try_iter()).collect();
        for path in files {
            if self.open.as_ref().is_some_and(|o| o.path == path) {
                continue;
            }
            let is_free = self.open.is_none() && !self.has_urgent_window();
            let elsewhere = self.updates.installer.filter(|_| !is_free).map(|i| (i.restart)(Some(path.as_path())));
            if !matches!(elsewhere, Some(Ok(()))) {
                self.request_open(path);
            }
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
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.remember_window();
        self.show(ui);
    }

    fn on_exit(&mut self) {
        self.save_window();
    }
}
