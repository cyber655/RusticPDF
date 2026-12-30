//! Adding a link, and the window that asks where it should lead. The same window
//! changes or removes a link that is already there.

use super::canvas::PlacedPage;
use super::draw::Tool;
use super::links::place_name;
use super::page_size::labeled_field;
use super::{App, Selected, theme};
use crate::geom::{Point, Quad};
use crate::link::{self, Target};
use crate::scene::Bounds;
use eframe::egui::{self, Align, Layout, Modifiers, Pos2, Ui};
use lopdf::ObjectId;

enum Place {
    /// The outlines of what gets a link.
    New(Vec<Quad>),
    /// A link of the page, by its place in the list there.
    Old(usize),
}

/// The window that asks where a link should lead.
pub(super) struct LinkWindow {
    page: ObjectId,
    place: Place,
    /// Where it leads so far.
    old: Option<Target>,
    /// Whether it should lead to a page instead of an address.
    to_page: bool,
    /// As typed.
    address: String,
    number: String,
    wants_focus: bool,
}

enum Answer {
    Cancel,
    Set(Target),
    Remove,
}

impl App {
    /// Make a link of what is selected, or else of the area that is drawn next.
    pub(super) fn start_link(&mut self) {
        match self.outlines_to_link() {
            Some((page, quads)) if !quads.is_empty() => self.ask_for_link(page, quads),
            _ => self.start_drawing(Tool::Link),
        }
    }

    fn outlines_to_link(&mut self) -> Option<(ObjectId, Vec<Quad>)> {
        if self.editor.is_some() {
            return self.text_to_mark();
        }
        self.finish_edits();
        let Selected { page, sel } = self.selected.clone()?;
        Some((page, self.scene(page)?.quads(&sel)))
    }

    /// Make a link of an area between two corners, as displayed.
    pub(super) fn link_area(&mut self, page: ObjectId, (from, to): (Point, Point)) {
        let Some(open) = &self.open else { return };
        let Some(to_page) = open.pdf.page_box(page).to_view().invert() else { return };
        let mut area = Bounds::EMPTY;
        area.add(&[to_page.apply(from), to_page.apply(to)]);
        self.ask_for_link(page, vec![area.corners()]);
    }

    /// If there is a link already, that one is changed.
    fn ask_for_link(&mut self, page: ObjectId, quads: Vec<Quad>) {
        let Some(open) = &self.open else { return };
        let place = match link::covering(&open.pdf, page, &quads) {
            Some(index) => Place::Old(index),
            None => Place::New(quads),
        };
        self.open_link_window(page, place);
    }

    /// Change the link at a screen position. Returns false if there is none.
    pub(super) fn change_link_at(&mut self, pos: Pos2, visible: &[PlacedPage]) -> bool {
        let Some((page, point)) = self.point_at(pos, visible) else { return false };
        let link = self.open.as_ref().and_then(|o| link::find(&o.pdf, page, point));
        let Some(index) = link else { return false };
        self.cancel_drawing();
        self.open_link_window(page, Place::Old(index));
        true
    }

    fn open_link_window(&mut self, page: ObjectId, place: Place) {
        let written = self.selected_address().unwrap_or_default();
        let Some(open) = &self.open else { return };
        let old = match &place {
            Place::Old(index) => link::target(&open.pdf, page, *index),
            Place::New(_) => None,
        };
        let (to_page, address, number) = match &old {
            Some(Target::Address(address)) => (false, address.clone(), String::new()),
            Some(Target::Page { page, .. }) => {
                let index = open.pdf.pages().iter().position(|p| p == page);
                (true, String::new(), index.map(|i| (i + 1).to_string()).unwrap_or_default())
            }
            None => (false, written, String::new()),
        };
        self.link_window = Some(LinkWindow { page, place, old, to_page, address, number, wants_focus: true });
    }

    /// The selected text, if that is an address itself.
    fn selected_address(&mut self) -> Option<String> {
        let Selected { page, sel } = self.selected.clone()?;
        let scene = self.scene(page)?;
        let text: String = scene.parts(&sel).into_iter().map(|(line, units)| scene.text(line, units)).collect();
        let text = text.trim();
        // Other text with a dot, such as "e.g.", would also be possible.
        let is_address = text.contains("://") || text.starts_with("www.") || text.contains('@');
        let is_address = is_address && !text.contains(char::is_whitespace) && link::read_address(text).is_some();
        is_address.then(|| text.to_string())
    }

    pub(super) fn show_link_window(&mut self) {
        // One question at a time.
        if self.confirm.is_some() || self.about.is_some() || self.password_window.is_some() {
            return;
        }
        let (Some(window), Some(open)) = (&mut self.link_window, &self.open) else { return };
        let modal = egui::Modal::new(egui::Id::unique("link")).frame(theme::dialog(&self.ctx));
        let modal = modal.show(&self.ctx, |ui| {
            ui.set_width(340.0);
            window.show(ui, open.pdf.pages())
        });
        let answer = if modal.should_close() { Some(Answer::Cancel) } else { modal.inner };
        let Some(answer) = answer else { return };
        if let Some(window) = self.link_window.take() {
            self.finish_link(window, answer);
        }
    }

    fn finish_link(&mut self, window: LinkWindow, answer: Answer) {
        let LinkWindow { page, place, old, .. } = window;
        let Some(open) = &mut self.open else { return };
        let (label, message, target) = match (answer, place) {
            (Answer::Set(target), Place::New(quads)) => {
                link::add(&mut open.pdf, page, &quads, &target);
                let key = self.ctx.format_modifiers(Modifiers::COMMAND);
                ("Add link", format!("Added the link. {key}-click opens it."), Some(target))
            }
            (Answer::Set(target), Place::Old(index)) if old.as_ref() != Some(&target) => {
                link::change(&mut open.pdf, page, index, &target);
                ("Change link", "Changed the link".into(), Some(target))
            }
            (Answer::Remove, Place::Old(index)) => {
                link::remove(&mut open.pdf, page, index);
                ("Remove link", "Removed the link".into(), old)
            }
            _ => return,
        };
        let about = target.and_then(|t| place_name(&t, open.pdf.pages())).unwrap_or_default();
        open.pdf.commit_about(label, about);
        self.confirm_success(message);
    }
}

impl LinkWindow {
    fn show(&mut self, ui: &mut Ui, pages: &[ObjectId]) -> Option<Answer> {
        ui.heading("Where should the link lead?");
        ui.add_space(8.0);
        let kinds = ["Website or mail", "Page in this file"];
        if let Some(i) = theme::segments(ui, &kinds, Some(usize::from(self.to_page))) {
            (self.to_page, self.wants_focus) = (i == 1, true);
        }
        ui.add_space(4.0);
        let is_entered = if self.to_page {
            let is_entered = labeled_field(ui, "Page number", &mut self.number, &mut self.wants_focus);
            ui.weak(format!("From 1 to {}", pages.len()));
            is_entered
        } else {
            let is_entered = labeled_field(ui, "Address", &mut self.address, &mut self.wants_focus);
            ui.weak("Such as example.com or jane@example.com");
            is_entered
        };
        ui.add_space(14.0);

        let target = self.target(pages);
        // Enter takes the focus away, but there is something to correct.
        self.wants_focus |= is_entered && target.is_none();
        let is_old = matches!(self.place, Place::Old(_));
        let mut answer = None;
        ui.horizontal(|ui| {
            if is_old && ui.button("Remove link").clicked() {
                answer = Some(Answer::Remove);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let name = if is_old { "Change link" } else { "Add link" };
                let is_clicked = ui.add_enabled_ui(target.is_some(), |ui| theme::primary(ui, name).clicked()).inner;
                if let Some(target) = target.filter(|_| is_clicked || is_entered) {
                    answer = Some(Answer::Set(target));
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(Answer::Cancel);
                }
            });
        });
        answer
    }

    /// Where the link should lead, if what was typed makes sense.
    fn target(&self, pages: &[ObjectId]) -> Option<Target> {
        if !self.to_page {
            return link::read_address(&self.address).map(Target::Address);
        }
        let number: usize = self.number.trim().parse().ok()?;
        let page = *pages.get(number.checked_sub(1)?)?;
        // On the same page as before, it stays at its place there.
        let is_there = |t: &&Target| matches!(t, Target::Page { page: old, .. } if *old == page);
        Some(self.old.as_ref().filter(is_there).cloned().unwrap_or(Target::Page { page, down: 0.0 }))
    }
}
