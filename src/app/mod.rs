//! User interface.

mod about;
mod add;
mod adjust;
mod align;
mod canvas;
mod clipboard;
pub mod commands;
mod history;
mod panel;
mod platform;
mod settings;
mod sidebar;
mod text_box;
mod textures;
pub mod updates;
mod website;

use crate::document::Pdf;
use crate::edit;
use crate::pdfium::Engine;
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
use textures::Textures;
use updates::Updates;

pub const ACCENT: Color32 = Color32::from_rgb(37, 120, 235);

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
}

#[derive(Clone, Copy, PartialEq)]
enum MessageKind {
    Hint,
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
    pub granularity: Granularity,
    canvas: CanvasState,
    sidebar: SidebarState,
    message: Option<Message>,
    confirm: Option<Next>,
    quitting: bool,
    title: String,
    settings: Settings,
    pub updates: Updates,
    /// The window "About RusticPDF", while it is open.
    about: Option<about::About>,
    /// The connection to the menus at the top of the screen.
    menu: Option<commands::Menu>,
    /// Whether the menus are in the window instead. Tests change it.
    pub menus_in_window: bool,
    /// What was chosen in them.
    chosen: Option<commands::Command>,
    /// Text pasted before this time does not go to the pointer.
    paste_in_middle_until: f64,
    /// The number field being typed in.
    typing: Option<panel::Typing>,
    /// It got the keys pressed in this frame, even if that has just ended it.
    number_has_keys: bool,
    /// The number field that shows its Enter button.
    enter_shown: Option<egui::Id>,
    /// Shows the print dialog for a finished PDF with a title. Tests replace it.
    pub print_dialog: fn(&[u8], &str) -> anyhow::Result<()>,
    /// Whether there is text to paste. Tests replace it.
    pub clipboard_has_text: fn() -> bool,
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
const UNDO: KeyboardShortcut = cmd(Key::Z);
const REDO: KeyboardShortcut = cmd_shift(Key::Z);

impl App {
    pub fn new(ctx: &Context, engine: Engine, settings: Settings) -> Self {
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        ctx.all_styles_mut(|s| {
            s.spacing.button_padding = egui::vec2(9.0, 4.0);
            s.spacing.item_spacing = egui::vec2(8.0, 7.0);
            // The shadow at scroll edges would tint the page.
            s.spacing.scroll.fade.strength = 0.0;
            s.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.55);
        });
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
            granularity: settings.granularity,
            canvas: CanvasState::default(),
            sidebar: SidebarState::default(),
            message: None,
            confirm: None,
            quitting: false,
            title: String::new(),
            settings,
            updates: Updates::default(),
            about: None,
            menu: None,
            menus_in_window: !cfg!(target_os = "macos"),
            chosen: None,
            paste_in_middle_until: 0.0,
            typing: None,
            number_has_keys: false,
            enter_shown: None,
            print_dialog: crate::print::show_dialog,
            clipboard_has_text: platform::clipboard_has_text,
        }
    }

    // ---- messages --------------------------------------------------------

    fn notify(&mut self, text: impl Into<String>) {
        let until = self.ctx.input(|i| i.time) + 4.0;
        self.message = Some(Message { text: text.into(), kind: MessageKind::Hint, until });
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

    pub fn open_path(&mut self, path: &Path) {
        match Pdf::open_path(path, &self.engine) {
            Ok(pdf) => {
                self.textures.clear();
                self.scenes.clear();
                self.known_sides = text_box::KnownSides::default();
                (self.selected, self.adjust, self.editor) = (None, None, None);
                self.placing_text = false;
                self.canvas = CanvasState::default();
                self.sidebar = SidebarState::default();
                self.message = None;
                self.open = Some(OpenFile { pdf, path: path.to_path_buf(), opened: std::time::SystemTime::now() });
            }
            Err(e) => self.error(e),
        }
    }

    /// Commit whatever is still in progress.
    fn finish_edits(&mut self) {
        self.finish_adjust();
        self.finish_text_editor(Ending::Keep);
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
        }
    }

    /// Returns true once the file is safely on disk.
    fn save(&mut self) -> bool {
        self.finish_edits();
        let Some(path) = self.open.as_ref().map(|o| o.path.clone()) else { return false };
        self.save_to(&path)
    }

    /// Asks for the place.
    fn save_as(&mut self) {
        self.finish_edits();
        let Some(open) = &self.open else { return };
        let mut dialog = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(open.name());
        if let Some(dir) = open.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else { return };
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        self.save_to(&path);
    }

    pub fn save_to(&mut self, path: &Path) -> bool {
        self.finish_edits();
        let Some(open) = &mut self.open else { return false };
        match open.pdf.save(path, &self.engine) {
            Ok(()) => {
                open.path = path.to_path_buf();
                let mut text = format!("Saved “{}”", open.name());
                if std::mem::take(&mut open.pdf.was_encrypted) {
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
            self.finish_text_editor(Ending::Discard);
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
        if self.message.as_ref().is_none_or(|m| m.kind == MessageKind::Hint) || names.len() == paths.len() {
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
        if self.confirm.is_some() || self.about.is_some() {
            return;
        }
        let ctx = self.ctx.clone();
        clipboard::accept_ctrl(&ctx);
        let hit = |s: &KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(s));
        // Longer shortcuts first: ⌘S would also match ⇧⌘S.
        // While typing, undo belongs to the text field.
        let typing = self.editor.is_some();
        let (save_as, redo) = (hit(&SAVE_AS), !typing && hit(&REDO));
        let (save, undo, open) = (hit(&SAVE), !typing && hit(&UNDO), hit(&OPEN));
        let print = hit(&PRINT) || hit(&PRINT_CTRL);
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
        if self.ctx.egui_wants_keyboard_input() || self.editor.is_some() || self.typing.is_some() {
            return;
        }
        self.copy_or_paste();
        let key = |k| ctx.input(|i| i.key_pressed(k));
        let mods = self.ctx.input(|i| i.modifiers);
        if key(Key::Escape) {
            if std::mem::take(&mut self.placing_text) {
                self.message = None;
            }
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
            self.edit_selected_text();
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
        let list = egui::ComboBox::from_id_salt("granularity").selected_text(name).width(84.0);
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

    fn toolbar(&mut self, ui: &mut Ui) {
        let tip = |s: &KeyboardShortcut| self.ctx.format_shortcut(s);
        let (open_tip, save_tip, save_as_tip) = (tip(&OPEN), tip(&SAVE), tip(&SAVE_AS));
        let print_tip = tip(&PRINT);
        let (undo_tip, redo_tip) = (tip(&UNDO), tip(&REDO));
        let has_file = self.open.is_some();
        let dirty = self.open.as_ref().is_some_and(|o| o.pdf.is_dirty()) || self.adjust.is_some();
        // In a small window only the buttons remain.
        let width = ui.available_width();
        let (show_label, show_page) = (width > 998.0, width > 903.0);
        ui.horizontal(|ui| {
            if ui.button("Open…").on_hover_text(open_tip).clicked() {
                self.start(Next::OpenDialog);
            }
            ui.add_enabled_ui(has_file, |ui| {
                if ui.add_enabled(dirty, egui::Button::new("Save")).on_hover_text(save_tip).clicked() {
                    self.save();
                }
                if ui.button("Save as…").on_hover_text(save_as_tip).clicked() {
                    self.save_as();
                }
                if ui.button("Print…").on_hover_text(print_tip).clicked() {
                    self.print();
                }
                ui.separator();
                self.add_button(ui);
                let history = self.open.as_ref().map(|o| &o.pdf);
                let undo = history.and_then(|p| p.undo_label()).map(|l| format!("Undo: {l}  {undo_tip}"));
                let redo = history.and_then(|p| p.redo_label()).map(|l| format!("Redo: {l}  {redo_tip}"));
                let button = |ui: &mut Ui, text, tip: &Option<String>| {
                    let r = ui.add_enabled(tip.is_some(), egui::Button::new(text));
                    r.on_hover_text(tip.clone().unwrap_or_default()).clicked()
                };
                if button(ui, "Undo", &undo) {
                    self.undo();
                }
                if button(ui, "Redo", &redo) {
                    self.redo();
                }
                self.history_button(ui);
                ui.separator();
                if show_label {
                    ui.label("Select text by");
                }
                self.granularity_choice(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Stays on until the user zooms.
                    let fit = egui::Button::new("Fit").selected(has_file && self.canvas.fit);
                    if ui.add(fit).on_hover_text("Fit the page width and center the page").clicked() {
                        self.canvas.fit_width();
                    }
                    if ui.button("+").on_hover_text("Zoom in").clicked() {
                        self.canvas.zoom_by(1.25);
                    }
                    ui.label(format!("{:.0} %", self.canvas.zoom * 100.0));
                    if ui.button("−").on_hover_text("Zoom out").clicked() {
                        self.canvas.zoom_by(0.8);
                    }
                    if let Some(o) = self.open.as_ref().filter(|_| show_page) {
                        ui.separator();
                        ui.label(format!("Page {} of {}", self.canvas.current + 1, o.pdf.pages().len()));
                    }
                });
            });
        });
    }

    fn confirm_dialog(&mut self) {
        let Some(next) = self.confirm.clone() else { return };
        let name = self.open.as_ref().map(|o| o.name()).unwrap_or_default();
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::unique("unsaved")).show(&self.ctx.clone(), |ui| {
            ui.set_width(340.0);
            ui.heading(format!("Save changes to “{name}”?"));
            ui.label("Your changes will be lost if you don't save them.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Don't save").clicked() {
                    choice = Some(1);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let save = egui::Button::new(egui::RichText::new("Save").color(Color32::WHITE)).fill(ACCENT);
                    if ui.add(save).clicked() {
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
        let fill = match m.kind {
            MessageKind::Error => Color32::from_rgb(176, 42, 48),
            MessageKind::Hint => Color32::from_gray(45),
        };
        let clicked = area
            .show(ui.ctx(), |ui| {
                egui::Frame::new().fill(fill).corner_radius(8).inner_margin(egui::Margin::symmetric(14, 9)).show(
                    ui,
                    |ui| {
                        ui.set_max_width(560.0);
                        ui.label(egui::RichText::new(&m.text).color(Color32::WHITE));
                    },
                );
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
        self.textures.is_idle() && self.updates.is_idle()
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = self.ctx.clone();
        self.textures.poll(&ctx);
        self.poll_updates();
        self.poll_menu();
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
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(5.0);
            website::beside(ui, |ui| self.toolbar(ui));
            ui.add_space(3.0);
        });
        self.update_bar(ui);
        if self.open.is_some() {
            self.show_sidebar(ui);
            self.show_panel(ui);
        }
        // Grey, so that white pages stand out.
        let visuals = ui.visuals();
        let desk = if visuals.dark_mode { visuals.extreme_bg_color } else { Color32::from_gray(205) };
        let frame = egui::Frame::new().fill(desk);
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
        self.confirm_dialog();
        self.about_window();
        self.show_message(ui);
        self.update_title();
        self.update_menu();
    }

    fn show_welcome(&mut self, ui: &mut Ui) {
        let hovering = self.ctx.input(|i| !i.raw.hovered_files.is_empty());
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.36);
            ui.heading(if hovering { "Drop to open" } else { "Drop a PDF here" });
            ui.add_space(6.0);
            if ui.button("Open…").clicked() {
                self.start(Next::OpenDialog);
            }
            ui.add_space((ui.available_height() - 140.0).max(20.0));
            self.update_settings(ui);
        });
        if hovering {
            let r = ui.max_rect().shrink(14.0);
            ui.painter().rect_stroke(r, 10, (2.0, ACCENT), egui::StrokeKind::Inside);
        }
    }

    /// Open a file the way the user would, asking about unsaved changes first.
    pub fn request_open(&mut self, path: PathBuf) {
        self.start(Next::Open(path));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}
