//! Copying and pasting outside of text that is being typed. In there, the
//! text field does it.

use super::canvas::PlacedPage;
use super::{App, cmd};
use crate::flow;
use crate::scene::Selection;
use eframe::egui::{self, Context, Event, Key, KeyboardShortcut, Modifiers, Ui, ViewportCommand};

pub const COPY: KeyboardShortcut = cmd(Key::C);
pub const PASTE: KeyboardShortcut = cmd(Key::V);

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

/// The menu entry. The text comes back as an event, like with the keyboard.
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
        let (copy, paste) = self.ctx.input(|i| {
            let has = |wanted: fn(&Event) -> bool| i.events.iter().any(wanted);
            (has(|e| matches!(e, Event::Copy)), has(|e| matches!(e, Event::Paste(t) if !t.trim().is_empty())))
        });
        if copy {
            self.copy_selected();
        }
        if paste {
            self.start_pasting();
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

    /// Open the text at the pointer, or new text if there is none. Its text
    /// field then takes what is pasted, still in this frame.
    fn start_pasting(&mut self) {
        let from_menu = self.ctx.input(|i| i.time) < std::mem::take(&mut self.paste_in_middle_until);
        let pointer = self.ctx.input(|i| i.pointer.hover_pos()).filter(|p| !from_menu && self.page_area().contains(*p));
        let at = pointer.and_then(|p| Some((p, self.page_at(p)?)));
        self.placing_text = false;
        if let Some((pos, page)) = at {
            if !self.type_at(pos, page) {
                self.type_new_text_at(pos, page);
            }
            return;
        }
        // In the middle of what is visible of the page.
        self.finish_edits();
        let Some(page) = self.open.as_ref().and_then(|o| o.pdf.pages().get(self.current_index()).copied()) else { return };
        if let Some(rect) = self.page_rect(page) {
            self.type_new_text_at(rect.intersect(self.page_area()).center(), PlacedPage { id: page, rect });
        }
    }

    /// The menu of a right-click where there is no text.
    pub(super) fn page_menu(&mut self, bg: &egui::Response) {
        let Some((pos, page)) = self.canvas.paste_at else { return };
        let mut paste = false;
        let is_open = super::theme::context_menu(bg).show(|ui| paste = paste_button(ui)).is_some();
        if paste || !is_open {
            self.canvas.paste_at = None;
        }
        if paste {
            self.type_new_text_at(pos, page);
        }
    }
}
