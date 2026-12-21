//! Page list: select, reorder, add and delete pages, and drop other PDFs in.

use super::{ACCENT, App, platform};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, StrokeKind, Ui, Vec2, vec2};
use lopdf::ObjectId;
use std::collections::HashSet;

#[derive(Default)]
pub struct SidebarState {
    /// Folded away by the user. Every opened file starts with the list visible.
    folded: bool,
    selected: HashSet<ObjectId>,
    anchor: Option<ObjectId>,
    dragging: bool,
    /// The page list was used last, so the Delete key is meant for pages.
    pub active: bool,
    /// Insert position under a file that is being dragged in.
    pub file_target: Option<usize>,
    last_current: Option<ObjectId>,
}

impl SidebarState {
    /// Forget selected pages as soon as the user works on the page itself.
    pub fn leave(&mut self) {
        self.active = false;
        self.selected.clear();
    }

    pub fn select(&mut self, pages: Vec<ObjectId>) {
        self.anchor = pages.first().copied();
        self.selected = pages.into_iter().collect();
    }
}

const LABEL: f32 = 20.0;
const GAP: f32 = 12.0;
const HEADING: f32 = 40.0;

/// "Page 3" or "Pages 2, 5–7".
fn page_numbers(pages: &[ObjectId], ids: &HashSet<ObjectId>) -> String {
    let mut runs: Vec<(usize, usize)> = vec![];
    for (i, _) in pages.iter().enumerate().filter(|(_, p)| ids.contains(p)) {
        match runs.last_mut() {
            Some((_, end)) if *end == i => *end = i + 1,
            _ => runs.push((i + 1, i + 1)),
        }
    }
    let name = if matches!(runs[..], [(a, b)] if a == b) { "Page" } else { "Pages" };
    let run = |(a, b): &(usize, usize)| if a == b { a.to_string() } else { format!("{a}–{b}") };
    format!("{name} {}", runs.iter().map(run).collect::<Vec<_>>().join(", "))
}

impl App {
    pub(super) fn delete_pages(&mut self) {
        self.finish_edits();
        let Some(open) = &mut self.open else { return };
        let mut ids = std::mem::take(&mut self.sidebar.selected);
        ids.retain(|p| open.pdf.pages().contains(p));
        if ids.is_empty() {
            return;
        }
        let numbers = page_numbers(open.pdf.pages(), &ids);
        match open.pdf.delete_pages(&ids) {
            Ok(()) => {
                let n = ids.len();
                open.pdf.commit_about("Delete pages", numbers);
                self.selected = None;
                self.notify(if n == 1 { "Deleted 1 page".into() } else { format!("Deleted {n} pages") });
            }
            Err(e) => self.error(e),
        }
    }

    fn add_page(&mut self, after: ObjectId) {
        self.finish_edits();
        let Some(open) = &mut self.open else { return };
        let page = open.pdf.add_page(after);
        let number = page_numbers(open.pdf.pages(), &HashSet::from([page]));
        open.pdf.commit_about("Add page", number);
        self.selected = None;
        self.canvas.go_to = Some(page);
        self.sidebar.select(vec![page]);
    }

    pub(super) fn show_sidebar(&mut self, ui: &mut Ui) {
        let hovered = self.ctx.input(|i| !i.raw.hovered_files.is_empty());
        let dropped = self.ctx.input(|i| !i.raw.dropped_files.is_empty());
        let file_pos = if hovered || dropped { platform::drop_position(&self.ctx) } else { None };
        if hovered {
            // The pointer moves without any events during a file drag.
            self.ctx.request_repaint_after_secs(0.03);
        }

        if self.sidebar.folded {
            // Files dropped now are inserted after the page in view.
            self.sidebar.file_target = None;
            self.canvas.near_thumbs.clear();
            egui::Panel::left("pages_closed").resizable(false).exact_size(40.0).show(ui, |ui| {
                ui.add_space(8.0);
                self.fold_pages_button(ui);
            });
            return;
        }
        let panel = egui::Panel::left("pages").default_size(180.0).size_range(130.0..=320.0);
        panel.show(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                self.fold_pages_button(ui);
                ui.heading("Pages");
            });
            egui::Panel::bottom("page_buttons").show(ui, |ui| {
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    let add = ui.button("Add PDF…").on_hover_text(
                        "Insert another PDF after the current page. You can also drop files between the pages.",
                    );
                    if add.clicked()
                        && let Some(files) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_files()
                    {
                        self.insert_files(&files, self.current_index() + 1);
                    }
                    let any = !self.sidebar.selected.is_empty();
                    let del = ui.add_enabled(any, egui::Button::new("Delete"));
                    if del.on_hover_text("Delete the selected pages").clicked() {
                        self.delete_pages();
                    }
                });
                ui.add_space(3.0);
            });
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                self.page_list(ui, file_pos, hovered);
            });
        });
    }

    /// Folds the page list away or back. In the same place either way.
    fn fold_pages_button(&mut self, ui: &mut Ui) {
        let folded = self.sidebar.folded;
        let (icon, tip) = if folded { ("»", "Show the page list") } else { ("«", "Hide the page list") };
        if ui.button(icon).on_hover_text(tip).clicked() {
            self.sidebar.folded = !folded;
            // The Delete key must not remove pages that cannot be seen.
            self.sidebar.leave();
        }
    }

    fn page_list(&mut self, ui: &mut Ui, file_pos: Option<Pos2>, hovered: bool) {
        let Some(open) = &self.open else { return };
        let pages = open.pdf.pages().to_vec();
        let area = ui.max_rect();
        let width = area.width() - 34.0;
        let sizes: Vec<Vec2> = pages
            .iter()
            .map(|p| {
                let (w, h) = open.pdf.page_box(*p).size();
                // Long strips (receipts) must not fill the whole list.
                let k = (width as f64 / w).min(width as f64 * 1.8 / h);
                vec2((w * k) as f32, (h * k) as f32)
            })
            .collect();

        let mut clicked = None;
        let (mut menu_opened, mut delete, mut add_after) = (false, false, None);
        let mut drop_at = None;
        let mut near = HashSet::new();
        let pointer = self.ctx.input(|i| i.pointer.latest_pos());
        let current = pages.get(self.canvas.current).copied();
        let follow = current != self.sidebar.last_current;
        self.sidebar.last_current = current;

        // Scroll along when something is dragged to the edge of the list.
        let drag_pos = if self.sidebar.dragging { pointer } else { file_pos };
        let mut scroll = 0.0;
        if let Some(p) = drag_pos.filter(|p| area.x_range().contains(p.x) && (hovered || self.sidebar.dragging)) {
            let speed = 700.0 * self.ctx.input(|i| i.stable_dt).min(0.05);
            if p.y < area.top() + 45.0 {
                scroll = speed;
            } else if p.y > area.bottom() - 45.0 && p.y < area.bottom() + 60.0 {
                scroll = -speed;
            }
            if scroll != 0.0 {
                self.ctx.request_repaint();
            }
        }

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if scroll != 0.0 {
                ui.scroll_with_delta(vec2(0.0, scroll));
            }
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.add_space(GAP);
            let mut middles = vec![];
            let mut top = ui.cursor().top();
            let first_top = top;
            for (i, (page, size)) in pages.iter().zip(&sizes).enumerate() {
                let cell = vec2(ui.available_width(), size.y + LABEL + GAP);
                let (cell, r) = ui.allocate_exact_size(cell, Sense::click_and_drag());
                let rect = Rect::from_min_size(Pos2::new(cell.center().x - size.x / 2.0, cell.top()), *size);
                middles.push(cell.top() + (size.y + LABEL) / 2.0);
                top = cell.bottom();
                if follow && Some(*page) == current && !self.sidebar.dragging {
                    ui.scroll_to_rect(cell, None);
                }
                if ui.is_rect_visible(cell.expand(600.0)) {
                    near.insert(*page);
                }
                if ui.is_rect_visible(cell) {
                    ui.painter().rect_filled(rect, 0, Color32::WHITE);
                    if let Some(open) = &self.open {
                        self.textures.thumb(ui, &open.pdf, *page, rect);
                    }
                    let chosen = self.sidebar.selected.contains(page);
                    let (stroke, color) = if chosen {
                        (egui::Stroke::new(3.0, ACCENT), ACCENT)
                    } else if Some(*page) == current {
                        (egui::Stroke::new(1.5, ui.visuals().strong_text_color()), ui.visuals().strong_text_color())
                    } else {
                        (egui::Stroke::new(1.0, Color32::from_gray(140)), ui.visuals().weak_text_color())
                    };
                    ui.painter().rect_stroke(rect, 1, stroke, StrokeKind::Outside);
                    let at = Pos2::new(cell.center().x, rect.bottom() + 4.0);
                    ui.painter().text(at, Align2::CENTER_TOP, i + 1, FontId::proportional(12.0), color);
                }
                if r.clicked() {
                    clicked = Some(*page);
                }
                if r.secondary_clicked() {
                    // The menu is for all selected pages if this is one of them.
                    if !self.sidebar.selected.contains(page) {
                        self.sidebar.select(vec![*page]);
                    }
                    menu_opened = true;
                }
                r.context_menu(|ui| {
                    let n = self.sidebar.selected.len();
                    let text = if n > 1 { format!("Delete {n} pages") } else { "Delete page".into() };
                    let button = ui.add_enabled(n < pages.len(), egui::Button::new(text));
                    if button.on_disabled_hover_text("A PDF needs at least one page.").clicked() {
                        delete = true;
                        ui.close();
                    }
                    let button = ui.button("Add empty page");
                    if button.on_hover_text("Right after this page, in the same size").clicked() {
                        add_after = Some(*page);
                        ui.close();
                    }
                });
                if r.drag_started() {
                    if !self.sidebar.selected.contains(page) {
                        self.sidebar.select(vec![*page]);
                    }
                    self.sidebar.dragging = true;
                }
            }

            // Where would something dropped right now end up?
            // The heading counts as the space above the first page shown.
            let mut target = area.expand(4.0);
            target.min.y -= HEADING;
            let pos = drag_pos.filter(|p| target.contains(*p));
            if let Some(p) = pos {
                let at = middles.iter().filter(|m| **m < p.y).count();
                let y = if at == 0 {
                    first_top - GAP / 2.0
                } else if at < pages.len() {
                    middles[at] - (sizes[at].y + LABEL) / 2.0 - GAP / 2.0
                } else {
                    top - GAP / 2.0
                };
                let line = Rect::from_center_size(Pos2::new(area.center().x, y), vec2(area.width() - 16.0, 4.0));
                ui.painter().rect_filled(line, 2, ACCENT);
                drop_at = Some(at);
            }
        });
        if hovered && drop_at.is_some() {
            ui.painter().rect_stroke(area.shrink(1.0), 4, (2.0, ACCENT), StrokeKind::Inside);
        }

        if self.sidebar.dragging {
            self.ctx.set_cursor_icon(CursorIcon::Grabbing);
            if !self.ctx.input(|i| i.pointer.any_down()) {
                self.sidebar.dragging = false;
                if let Some(at) = drop_at {
                    self.finish_edits();
                    if let Some(open) = &mut self.open {
                        let from = page_numbers(&pages, &self.sidebar.selected);
                        open.pdf.move_pages(&self.sidebar.selected, at);
                        let to = page_numbers(open.pdf.pages(), &self.sidebar.selected);
                        open.pdf.commit_about("Move pages", format!("{from} → {to}"));
                    }
                }
            }
        }
        if hovered || file_pos.is_some() {
            self.sidebar.file_target = drop_at;
        }

        if clicked.is_some() || menu_opened || self.sidebar.dragging {
            self.sidebar.active = true;
        }
        if menu_opened {
            self.finish_edits();
            self.selected = None;
        }
        if delete {
            self.delete_pages();
        }
        if let Some(page) = add_after {
            self.add_page(page);
        }
        if let Some(page) = clicked {
            self.finish_edits();
            self.selected = None;
            let mods = self.ctx.input(|i| i.modifiers);
            let index = |p: ObjectId| pages.iter().position(|q| *q == p);
            if mods.command {
                if !self.sidebar.selected.remove(&page) {
                    self.sidebar.selected.insert(page);
                }
                self.sidebar.anchor = Some(page);
            } else if let (true, Some(a), Some(b)) =
                (mods.shift, self.sidebar.anchor.and_then(index), index(page))
            {
                self.sidebar.selected = pages[a.min(b)..=a.max(b)].iter().copied().collect();
            } else {
                self.sidebar.select(vec![page]);
                self.canvas.go_to = Some(page);
            }
        }
        self.canvas.near_thumbs = near;
    }
}
