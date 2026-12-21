//! Page list: select, reorder, add and delete pages, and drop other PDFs in.

use super::{ACCENT, App, platform};
use crate::document::Pdf;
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

    /// Something is done with all selected pages if this is one of them, and
    /// else only with this one.
    fn select_for_action(&mut self, page: ObjectId) {
        if !self.selected.contains(&page) {
            self.select(vec![page]);
        }
    }
}

/// Files that are being dragged over the window, and where if that is known.
#[derive(Clone, Copy)]
enum FileDrag {
    None,
    Hovering(Option<Pos2>),
    Dropped(Option<Pos2>),
}

impl FileDrag {
    fn of(ctx: &egui::Context) -> Self {
        let (hovered, dropped) = ctx.input(|i| (!i.raw.hovered_files.is_empty(), !i.raw.dropped_files.is_empty()));
        match (hovered, dropped) {
            (true, _) => FileDrag::Hovering(platform::drop_position(ctx)),
            (false, true) => FileDrag::Dropped(platform::drop_position(ctx)),
            (false, false) => FileDrag::None,
        }
    }

    fn pos(self) -> Option<Pos2> {
        match self {
            FileDrag::None => None,
            FileDrag::Hovering(pos) | FileDrag::Dropped(pos) => pos,
        }
    }

    fn is_hovering(self) -> bool {
        matches!(self, FileDrag::Hovering(_))
    }
}

/// What the user did in the page list during this frame.
#[derive(Default)]
struct ListInput {
    clicked: Option<ObjectId>,
    menu_opened: bool,
    chosen: Option<MenuEntry>,
    /// Where something dropped right now would be inserted.
    drop_at: Option<usize>,
}

enum MenuEntry {
    DeletePages,
    AddPageAfter(ObjectId),
}

/// Height of the page number below a page.
const LABEL: f32 = 20.0;
const GAP: f32 = 12.0;
const HEADING: f32 = 40.0;
/// Space beside the pages, for both sides together.
const SIDES: f32 = 34.0;
/// Pages are at most this much higher than the list is wide, because long
/// strips (receipts) must not fill all of it.
const HIGHEST: f64 = 1.8;
/// Something dragged closer than this to the edge of the list scrolls it.
const SCROLL_EDGE: f32 = 45.0;
/// It may also be this far below the list.
const SCROLL_BELOW: f32 = 60.0;
/// Points per second.
const SCROLL_SPEED: f32 = 700.0;
/// Pages this close to the visible part are drawn in advance.
const NEAR: f32 = 600.0;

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
        let files = FileDrag::of(&self.ctx);
        if files.is_hovering() {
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
                self.page_list(ui, files);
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

    fn page_list(&mut self, ui: &mut Ui, files: FileDrag) {
        let Some(open) = &self.open else { return };
        let pages = open.pdf.pages().to_vec();
        let area = ui.max_rect();
        let sizes = thumb_sizes(&open.pdf, area.width() - SIDES);
        let dragged_to = if self.sidebar.dragging { self.ctx.input(|i| i.pointer.latest_pos()) } else { files.pos() };
        let scroll = if self.sidebar.dragging || files.is_hovering() { self.edge_scroll(area, dragged_to) } else { 0.0 };

        let list = egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if scroll != 0.0 {
                ui.scroll_with_delta(vec2(0.0, scroll));
            }
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.add_space(GAP);
            let mut input = ListInput::default();
            let cells = self.draw_pages(ui, &pages, &sizes, &mut input);
            input.drop_at = drop_target(ui, area, dragged_to, &cells);
            input
        });
        let input = list.inner;
        if files.is_hovering() && input.drop_at.is_some() {
            ui.painter().rect_stroke(area.shrink(1.0), 4, (2.0, ACCENT), StrokeKind::Inside);
        }
        if files.is_hovering() || files.pos().is_some() {
            self.sidebar.file_target = input.drop_at;
        }
        self.apply_list_input(input, &pages);
    }

    /// How far to scroll along when something is dragged to the edge of the list.
    fn edge_scroll(&self, area: Rect, dragged_to: Option<Pos2>) -> f32 {
        let Some(p) = dragged_to.filter(|p| area.x_range().contains(p.x)) else { return 0.0 };
        let step = SCROLL_SPEED * self.ctx.input(|i| i.stable_dt).min(0.05);
        let scroll = if p.y < area.top() + SCROLL_EDGE {
            step
        } else if p.y > area.bottom() - SCROLL_EDGE && p.y < area.bottom() + SCROLL_BELOW {
            -step
        } else {
            0.0
        };
        if scroll != 0.0 {
            self.ctx.request_repaint();
        }
        scroll
    }

    /// Returns the place of every page together with its number.
    fn draw_pages(&mut self, ui: &mut Ui, pages: &[ObjectId], sizes: &[Vec2], input: &mut ListInput) -> Vec<Rect> {
        let current = pages.get(self.canvas.current).copied();
        let follow = current != self.sidebar.last_current;
        self.sidebar.last_current = current;
        self.canvas.near_thumbs.clear();
        let mut cells = vec![];
        for (i, (&page, size)) in pages.iter().zip(sizes).enumerate() {
            let cell = vec2(ui.available_width(), size.y + LABEL + GAP);
            let (cell, r) = ui.allocate_exact_size(cell, Sense::click_and_drag());
            cells.push(cell);
            let is_current = Some(page) == current;
            if follow && is_current && !self.sidebar.dragging {
                ui.scroll_to_rect(cell, None);
            }
            if ui.is_rect_visible(cell.expand(NEAR)) {
                self.canvas.near_thumbs.insert(page);
            }
            if ui.is_rect_visible(cell) {
                let rect = Rect::from_min_size(Pos2::new(cell.center().x - size.x / 2.0, cell.top()), *size);
                self.draw_page(ui, page, rect, i + 1, is_current);
            }
            if r.clicked() {
                input.clicked = Some(page);
            }
            if r.secondary_clicked() {
                self.sidebar.select_for_action(page);
                input.menu_opened = true;
            }
            r.context_menu(|ui| {
                if let Some(entry) = page_menu(ui, page, self.sidebar.selected.len(), pages.len()) {
                    input.chosen = Some(entry);
                    ui.close();
                }
            });
            if r.drag_started() {
                self.sidebar.select_for_action(page);
                self.sidebar.dragging = true;
            }
        }
        cells
    }

    fn draw_page(&mut self, ui: &Ui, page: ObjectId, rect: Rect, number: usize, is_current: bool) {
        ui.painter().rect_filled(rect, 0, Color32::WHITE);
        if let Some(open) = &self.open {
            self.textures.thumb(ui, &open.pdf, page, rect);
        }
        let visuals = ui.visuals();
        let (width, border, label) = if self.sidebar.selected.contains(&page) {
            (3.0, ACCENT, ACCENT)
        } else if is_current {
            (1.5, visuals.strong_text_color(), visuals.strong_text_color())
        } else {
            (1.0, Color32::from_gray(140), visuals.weak_text_color())
        };
        ui.painter().rect_stroke(rect, 1, (width, border), StrokeKind::Outside);
        let at = Pos2::new(rect.center().x, rect.bottom() + 4.0);
        ui.painter().text(at, Align2::CENTER_TOP, number, FontId::proportional(12.0), label);
    }

    fn apply_list_input(&mut self, input: ListInput, pages: &[ObjectId]) {
        if self.sidebar.dragging {
            self.ctx.set_cursor_icon(CursorIcon::Grabbing);
            if !self.ctx.input(|i| i.pointer.any_down()) {
                self.sidebar.dragging = false;
                if let Some(at) = input.drop_at {
                    self.move_selected_pages(at, pages);
                }
            }
        }
        if input.clicked.is_some() || input.menu_opened || self.sidebar.dragging {
            self.sidebar.active = true;
        }
        if input.menu_opened {
            self.finish_edits();
            self.selected = None;
        }
        match input.chosen {
            Some(MenuEntry::DeletePages) => self.delete_pages(),
            Some(MenuEntry::AddPageAfter(page)) => self.add_page(page),
            None => {}
        }
        if let Some(page) = input.clicked {
            self.click_page(page, pages);
        }
    }

    fn move_selected_pages(&mut self, at: usize, pages: &[ObjectId]) {
        self.finish_edits();
        let Some(open) = &mut self.open else { return };
        let from = page_numbers(pages, &self.sidebar.selected);
        open.pdf.move_pages(&self.sidebar.selected, at);
        let to = page_numbers(open.pdf.pages(), &self.sidebar.selected);
        open.pdf.commit_about("Move pages", format!("{from} → {to}"));
    }

    fn click_page(&mut self, page: ObjectId, pages: &[ObjectId]) {
        self.finish_edits();
        self.selected = None;
        let mods = self.ctx.input(|i| i.modifiers);
        let index = |p: ObjectId| pages.iter().position(|q| *q == p);
        if mods.command {
            if !self.sidebar.selected.remove(&page) {
                self.sidebar.selected.insert(page);
            }
            self.sidebar.anchor = Some(page);
        } else if let (true, Some(a), Some(b)) = (mods.shift, self.sidebar.anchor.and_then(index), index(page)) {
            self.sidebar.selected = pages[a.min(b)..=a.max(b)].iter().copied().collect();
        } else {
            self.sidebar.select(vec![page]);
            self.canvas.go_to = Some(page);
        }
    }
}

fn thumb_sizes(pdf: &Pdf, width: f32) -> Vec<Vec2> {
    let size = |page: &ObjectId| {
        let (w, h) = pdf.page_box(*page).size();
        let k = (width as f64 / w).min(width as f64 * HIGHEST / h);
        vec2((w * k) as f32, (h * k) as f32)
    };
    pdf.pages().iter().map(size).collect()
}

fn page_menu(ui: &mut Ui, page: ObjectId, selected: usize, pages: usize) -> Option<MenuEntry> {
    let text = if selected > 1 { format!("Delete {selected} pages") } else { "Delete page".into() };
    let delete = ui.add_enabled(selected < pages, egui::Button::new(text));
    let delete = delete.on_disabled_hover_text("A PDF needs at least one page.").clicked();
    let add = ui.button("Add empty page").on_hover_text("Right after this page, in the same size").clicked();
    if delete {
        Some(MenuEntry::DeletePages)
    } else {
        add.then_some(MenuEntry::AddPageAfter(page))
    }
}

/// Shows where something dropped right now would end up, and returns in front of
/// which page that is.
fn drop_target(ui: &Ui, area: Rect, dragged_to: Option<Pos2>, cells: &[Rect]) -> Option<usize> {
    // The heading counts as the space above the first page shown.
    let mut target = area.expand(4.0);
    target.min.y -= HEADING;
    let p = dragged_to.filter(|p| target.contains(*p))?;
    let middle = |cell: &Rect| cell.top() + (cell.height() - GAP) / 2.0;
    let at = cells.iter().filter(|cell| middle(cell) < p.y).count();
    let y = cells.get(at).map_or(cells.last()?.bottom(), Rect::top) - GAP / 2.0;
    let line = Rect::from_center_size(Pos2::new(area.center().x, y), vec2(area.width() - 16.0, 4.0));
    ui.painter().rect_filled(line, 2, ACCENT);
    Some(at)
}
