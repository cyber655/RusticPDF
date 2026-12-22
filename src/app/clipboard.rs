//! Copying and pasting outside of text that is being typed. In there, the
//! text field does it.

use super::canvas::PlacedPage;
use super::{App, cmd};
use crate::flow;
use crate::picture::NewPicture;
use crate::scene::Selection;
use eframe::egui::{self, ColorImage, Context, Event, Key, KeyboardShortcut, Modifiers, Pos2, Ui, ViewportCommand};

pub const COPY: KeyboardShortcut = cmd(Key::C);
pub const PASTE: KeyboardShortcut = cmd(Key::V);

/// A position on the screen, and the page there.
type Place = (Pos2, PlacedPage);

/// Where a menu wants something to be pasted.
pub struct Target {
    /// Otherwise in the middle of what is visible.
    at: Option<Place>,
    /// The content comes back a little later, or never.
    until: f64,
}

/// On a Mac it is ⌘C, but many people are used to Ctrl from other systems.
pub fn accept_ctrl(ctx: &Context) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let paste = ctx.input_mut(|i| {
        for event in &mut i.events {
            let Event::Key { key, pressed: true, modifiers: Modifiers::CTRL, .. } = event else { continue };
            match key {
                Key::C => *event = Event::Copy,
                Key::X => *event = Event::Cut,
                _ => {}
            }
        }
        i.consume_key(Modifiers::CTRL, Key::V)
    });
    if paste {
        ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
    }
}

/// The menu entry. The content comes back as an event, like with the keyboard.
pub fn paste_button(ui: &mut Ui) -> bool {
    let button = egui::Button::new("Paste").shortcut_text(ui.ctx().format_shortcut(&PASTE));
    let clicked = ui.add(button).clicked();
    if clicked {
        ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
        ui.close();
    }
    clicked
}

impl App {
    /// The keys for it, while no text is being typed.
    pub(super) fn copy_or_paste(&mut self) {
        let (copy, text) = self.ctx.input(|i| {
            let text = i.events.iter().find_map(|e| if let Event::Paste(t) = e { Some(t.clone()) } else { None });
            (i.events.iter().any(|e| matches!(e, Event::Copy)), text)
        });
        if copy {
            self.copy_selected();
        }
        if self.paste_picture() {
            return;
        }
        match text {
            Some(text) if !is_blank(&text) => self.start_pasting(),
            Some(_) => {
                if let Some(image) = (self.clipboard_picture)() {
                    self.place_pasted(&image);
                }
            }
            None => {}
        }
    }

    fn copy_selected(&mut self) {
        self.finish_adjust();
        let Some(selected) = self.selected.clone() else { return };
        let Some(scene) = self.scene(selected.page) else { return };
        if !scene.parts(&selected.sel).iter().all(|(line, _)| scene.is_readable(*line)) {
            self.error(anyhow::anyhow!("This PDF does not say which letters this text contains, so it cannot be copied."));
            return;
        }
        let text = match &selected.sel {
            Selection::Text { line, units } => scene.text(*line, units.clone()).trim().to_string(),
            Selection::Paragraph(lines) => flow::text_of(&scene, lines),
            Selection::Picture(_) | Selection::Drawing(_) => return self.notify("Only text can be copied"),
        };
        if !text.is_empty() {
            self.ctx.copy_text(text);
        }
    }

    /// What is pasted next goes to this place, or to the middle of what is
    /// visible, because the pointer is where a menu was.
    pub(super) fn paste_next_at(&mut self, at: Option<Place>) {
        self.paste_target = Some(Target { at, until: self.ctx.input(|i| i.time) + 1.0 });
    }

    /// Where to paste: where a menu was opened or at the pointer. Otherwise it
    /// goes to the middle of what is visible.
    fn paste_place(&mut self) -> Option<Place> {
        let now = self.ctx.input(|i| i.time);
        if let Some(target) = self.paste_target.take().filter(|t| now < t.until) {
            return target.at;
        }
        let pointer = self.ctx.input(|i| i.pointer.hover_pos()).filter(|p| self.page_area().contains(*p));
        pointer.and_then(|p| Some((p, self.page_at(p)?)))
    }

    pub(super) fn middle_of_view(&self) -> Option<Place> {
        let page = self.open.as_ref()?.pdf.pages().get(self.current_index()).copied()?;
        let rect = self.page_rect(page)?;
        Some((rect.intersect(self.page_area()).center(), PlacedPage { id: page, rect }))
    }

    /// Open the text at the place, or new text if there is none. Its text
    /// field then takes what is pasted, still in this frame.
    fn start_pasting(&mut self) {
        self.placing_text = false;
        self.cancel_drawing();
        if let Some((pos, page)) = self.paste_place() {
            if !self.type_at(pos, page) {
                self.type_new_text_at(pos, page);
            }
            return;
        }
        self.finish_edits();
        if let Some((pos, page)) = self.middle_of_view() {
            self.type_new_text_at(pos, page);
        }
    }

    /// Put a pasted picture on the page. Returns false if none was pasted.
    pub(super) fn paste_picture(&mut self) -> bool {
        let pasted = self.ctx.input(|i| {
            i.events.iter().rev().find_map(|e| if let Event::PasteImage(image) = e { Some(image.clone()) } else { None })
        });
        let Some(image) = pasted else { return false };
        self.place_pasted(&image);
        true
    }

    fn place_pasted(&mut self, image: &ColorImage) {
        if self.open.is_some() {
            let at = self.paste_place();
            self.place_picture(NewPicture::pasted(image), "Pasted".into(), at);
        }
    }

    /// The menu of a right-click where there is no text.
    pub(super) fn page_menu(&mut self, bg: &egui::Response) {
        let Some(at) = self.canvas.paste_at else { return };
        let mut paste = false;
        let is_open = super::theme::context_menu(bg).show(|ui| paste = paste_button(ui)).is_some();
        if paste || !is_open {
            self.canvas.paste_at = None;
        }
        if paste {
            self.paste_next_at(Some(at));
        }
    }
}

/// Some programs add a placeholder to a copied picture, which is no text.
fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c.is_control() || c == '\u{FFFC}')
}
