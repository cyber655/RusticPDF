//! Page list: select, reorder, turn, add and delete pages, and drop other PDFs in.

use super::clipboard::CopiedPages;
use super::page_size::{SizeEntry, size_entries};
use super::theme::{self, Side, icons};
use super::{App, platform};
use crate::document::{PageSize, Pdf};
use eframe::egui::{self, Align2, Color32, CursorIcon, Pos2, Rect, Sense, StrokeKind, Ui, Vec2, vec2};
use lopdf::ObjectId;
use std::collections::HashSet;

#[derive(Default)]
pub struct SidebarState {
    /// Folded away by the user. Every opened file starts with the list visible.
    folded: bool,
    pub(super) selected: HashSet<ObjectId>,
    anchor: Option<ObjectId>,
    pub(super) dragging: bool,
    /// The page list was used last, so the Delete key is meant for pages.
    pub active: bool,
    /// Insert position under a file that is being dragged in.
    pub file_target: Option<usize>,
    last_current: Option<ObjectId>,
    /// How the list was shown last. None until it has been.
    shown: Option<Shown>,
}

/// How the page list was shown in the last frame.
#[derive(Clone, Copy)]
struct Shown {
    width: f32,
    /// How far it was scrolled down.
    top: f32,
    scroll_id: egui::Id,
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
    /// Clockwise, in degrees.
    RotatePages(i64),
    /// The same for all pages of the file, whatever is selected.
    RotateAllPages(i64),
    AddPageAfter(ObjectId, SizeEntry),
    CopyPages,
    PastePages,
}

/// Height of the page number below a page.
const LABEL: f32 = 24.0;
const GAP: f32 = 12.0;
const HEADING: f32 = 40.0;
const ADD_PDF: &str = "Add PDF…";
/// In a narrower list, the button to add a PDF is just an icon.
const NAME_FROM: f32 = 161.0;
/// Space beside the pages, for both sides together.
const SIDES: f32 = 44.0;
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
pub(super) fn page_numbers(pages: &[ObjectId], ids: &HashSet<ObjectId>) -> String {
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

/// "1 page" or "3 pages".
pub(super) fn count_of(pages: usize) -> String {
    if pages == 1 { "1 page".into() } else { format!("{pages} pages") }
}

impl App {
    /// Go to pages that were just added, and select them in the list.
    pub(super) fn show_added(&mut self, pages: Vec<ObjectId>) {
        self.selected = None;
        self.canvas.go_to = pages.first().copied();
        self.sidebar.select(pages);
    }

    /// Pages that came with a change are gone when it is undone, so they cannot stay selected.
    pub(super) fn forget_lost_pages(&mut self) {
        let Some(open) = &self.open else { return };
        let pages: HashSet<ObjectId> = open.pdf.pages().iter().copied().collect();
        self.sidebar.selected.retain(|p| pages.contains(p));
    }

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
                open.pdf.commit_about("Delete pages", numbers);
                self.selected = None;
                self.notify(format!("Deleted {}", count_of(ids.len())));
            }
            Err(e) => self.error(e),
        }
    }

    /// Turn the selected pages, or else the one in view. Clockwise, in degrees.
    pub(super) fn rotate_pages(&mut self, degrees: i64) {
        self.finish_edits();
        let current = self.current_index();
        let Some(open) = &self.open else { return };
        let mut ids = self.sidebar.selected.clone();
        ids.retain(|p| open.pdf.pages().contains(p));
        if ids.is_empty() {
            ids.extend(open.pdf.pages().get(current));
        }
        self.rotate(&ids, degrees);
    }

    /// Turn only this page, whatever is selected in the list.
    pub(super) fn rotate_page(&mut self, page: ObjectId, degrees: i64) {
        self.finish_edits();
        if self.open.as_ref().is_some_and(|o| o.pdf.pages().contains(&page)) {
            self.rotate(&HashSet::from([page]), degrees);
        }
    }

    fn rotate_all_pages(&mut self, degrees: i64) {
        self.finish_edits();
        let Some(open) = &self.open else { return };
        let ids: HashSet<ObjectId> = open.pdf.pages().iter().copied().collect();
        self.rotate(&ids, degrees);
    }

    fn rotate(&mut self, ids: &HashSet<ObjectId>, degrees: i64) {
        let Some(open) = &mut self.open else { return };
        open.pdf.rotate_pages(ids, degrees);
        let numbers = page_numbers(open.pdf.pages(), ids);
        open.pdf.commit_about(if ids.len() == 1 { "Rotate page" } else { "Rotate pages" }, numbers);
        self.selected = None;
    }

    /// Add an empty page after the one in view.
    pub(super) fn add_page_here(&mut self, size: SizeEntry) {
        let current = self.open.as_ref().and_then(|o| o.pdf.pages().get(self.current_index()).copied());
        if let Some(current) = current {
            self.add_page_after(current, size);
        }
    }

    fn add_page_after(&mut self, page: ObjectId, size: SizeEntry) {
        match size {
            SizeEntry::Size(size) => self.add_page(page, size),
            SizeEntry::Custom => self.ask_for_page_size(page),
        }
    }

    pub(super) fn add_page(&mut self, after: ObjectId, size: PageSize) {
        self.finish_edits();
        let Some(open) = &mut self.open else { return };
        let page = open.pdf.add_page(after, size);
        let number = page_numbers(open.pdf.pages(), &HashSet::from([page]));
        open.pdf.commit_about("Add page", number);
        self.selected = None;
        self.canvas.go_to = Some(page);
        self.sidebar.select(vec![page]);
        self.sidebar.active = true;
    }

    pub(super) fn show_sidebar(&mut self, ui: &mut Ui) {
        // While reading, dropped files are opened instead of inserted.
        let files = if self.settings.read_mode { FileDrag::None } else { FileDrag::of(&self.ctx) };
        if files.is_hovering() {
            // The pointer moves without any events during a file drag.
            self.ctx.request_repaint_after_secs(0.03);
        }

        let margin = egui::Margin { left: 8, right: 8, top: 8, bottom: 0 };
        let frame = egui::Frame::new().fill(theme::palette(ui).surface).inner_margin(margin);
        if self.sidebar.folded {
            // Files dropped now are inserted after the page in view.
            self.sidebar.file_target = None;
            self.canvas.near_thumbs.clear();
            let panel = egui::Panel::left("pages_closed").resizable(false).exact_size(44.0);
            panel.frame(frame).show(ui, |ui| self.fold_pages_button(ui));
            return;
        }
        let panel = egui::Panel::left("pages").default_size(180.0).size_range(130.0..=320.0);
        panel.frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                self.fold_pages_button(ui);
                ui.label(theme::title("Pages", 16.0).color(theme::palette(ui).strong));
            });
            let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 8));
            if !self.settings.read_mode {
                egui::Panel::bottom("page_buttons").frame(frame).show(ui, |ui| {
                    ui.horizontal(|ui| self.page_buttons(ui));
                });
            }
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                self.page_list(ui, files);
            });
        });
    }

    fn page_buttons(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 2.0;
        let tip = "Insert another PDF after the current page. You can also drop files between the pages.";
        let add = if ui.available_width() < NAME_FROM {
            theme::icon_button(ui, true, icons::ADD_PDF, ADD_PDF)
        } else {
            // Less than usual, so that all three fit into the list as it is at first.
            ui.scope(|ui| {
                ui.spacing_mut().button_padding.x = 7.0;
                ui.add(theme::quiet((theme::icon(icons::ADD_PDF), ADD_PDF)))
            })
            .inner
        };
        if add.on_hover_text(tip).clicked()
            && let Some(files) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_files()
        {
            self.insert_files(&files, self.current_index() + 1);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let any = !self.sidebar.selected.is_empty();
            let delete = theme::icon_button(ui, any, icons::DELETE, "Delete the selected pages");
            if delete.on_hover_text("Delete the selected pages").clicked() {
                self.delete_pages();
            }
            let new = theme::icon_button(ui, true, icons::ADD_PAGE, "New page");
            let new = new.on_hover_text("Add an empty page after the current one, in the size you choose");
            if let Some(size) = theme::menu(&new).show(size_entries).and_then(|r| r.inner) {
                self.add_page_here(size);
            }
        });
    }

    /// Folds the page list away or back. In the same place either way.
    fn fold_pages_button(&mut self, ui: &mut Ui) {
        let folded = self.sidebar.folded;
        let tip = if folded { "Show the page list" } else { "Hide the page list" };
        if theme::fold_button(ui, Side::Left, !folded, tip).clicked() {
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

        let mut list = egui::ScrollArea::vertical().id_salt(open.id).auto_shrink(false);
        if let Some(shown) = self.sidebar.shown.filter(|shown| shown.width != area.width()) {
            let before = thumb_sizes(&open.pdf, shown.width - SIDES);
            let top = top_after_resize(&before, &sizes, shown.top, area.height(), self.canvas.current);
            list = list.vertical_scroll_offset(top);
            // A scroll animation that is still running aims at the old place.
            egui::containers::scroll_area::State::default().store(&self.ctx, shown.scroll_id);
        }
        let list = list.show(ui, |ui| {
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
        self.sidebar.shown = Some(Shown { width: area.width(), top: list.state.clamped_offset().y, scroll_id: list.id });
        let input = list.inner;
        if files.is_hovering() && input.drop_at.is_some() {
            ui.painter().rect_stroke(area.shrink(1.0), 4, (2.0, theme::palette(ui).primary), StrokeKind::Inside);
        }
        if files.is_hovering() || files.pos().is_some() {
            self.sidebar.file_target = input.drop_at;
        }
        self.apply_list_input(input, &pages);
    }

    /// How far to scroll along when something is dragged to the edge of a list, or of
    /// the pages.
    pub(super) fn edge_scroll(&self, area: Rect, dragged_to: Option<Pos2>) -> f32 {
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
            theme::context_menu(&r).show(|ui| {
                let copied = self.copied_pages.as_ref().map(CopiedPages::count);
                let selected = self.sidebar.selected.len();
                let entry = if self.settings.read_mode {
                    copy_entry(ui, &pages_named(selected))
                } else {
                    page_menu(ui, page, selected, pages.len(), copied)
                };
                if let Some(entry) = entry {
                    input.chosen = Some(entry);
                    ui.close();
                }
            });
            if r.drag_started() && !self.settings.read_mode {
                self.sidebar.select_for_action(page);
                self.sidebar.dragging = true;
            }
        }
        cells
    }

    fn draw_page(&mut self, ui: &Ui, page: ObjectId, rect: Rect, number: usize, is_current: bool) {
        let palette = theme::palette(ui);
        let is_selected = self.sidebar.selected.contains(&page);
        if is_selected {
            let tile = Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.bottom() + LABEL)).expand2(vec2(9.0, 0.0));
            ui.painter().rect_filled(Rect::from_min_max(tile.min - vec2(0.0, 9.0), tile.max), 9, palette.tint);
        }
        ui.painter().rect_filled(rect, 0, Color32::WHITE);
        if let Some(open) = &self.open {
            self.textures.thumb(ui, &open.pdf, page, rect);
        }
        let (width, border) = if is_selected { (1.5, palette.primary) } else { (1.0, palette.page_border) };
        ui.painter().rect_stroke(rect, 0, (width, border), StrokeKind::Outside);
        // The number of the page in view is on a filled background.
        let label = match (is_current, is_selected) {
            (true, true) => palette.on_primary,
            (true, false) => palette.surface,
            (false, true) => palette.on_tint,
            (false, false) => palette.weak,
        };
        let galley = ui.painter().layout_no_wrap(number.to_string(), theme::medium(12.0), label);
        let middle = Pos2::new(rect.center().x, rect.bottom() + LABEL / 2.0 + 1.0);
        if is_current {
            let pill = Rect::from_center_size(middle, vec2((galley.size().x + 12.0).max(22.0), 17.0));
            ui.painter().rect_filled(pill, 8.5, if is_selected { palette.primary } else { palette.strong });
        }
        ui.painter().galley(Align2::CENTER_CENTER.anchor_size(middle, galley.size()).min, galley, label);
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
            Some(MenuEntry::RotatePages(degrees)) => self.rotate_pages(degrees),
            Some(MenuEntry::RotateAllPages(degrees)) => self.rotate_all_pages(degrees),
            Some(MenuEntry::AddPageAfter(page, size)) => self.add_page_after(page, size),
            Some(MenuEntry::CopyPages) => self.copy_pages(),
            Some(MenuEntry::PastePages) => self.insert_copied_pages(),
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

/// Top edge and height of every page in the list, with the gap above it.
fn page_spans(sizes: &[Vec2]) -> Vec<(f32, f32)> {
    let mut bottom = 0.0;
    let span = |size: &Vec2| {
        let top = bottom;
        let height = GAP + size.y + LABEL;
        bottom += height;
        (top, height)
    };
    sizes.iter().map(span).collect()
}

/// How far the list has to be scrolled down after its pages got other sizes, so
/// that the current page stays where it is. If that one is out of sight, the
/// page in the middle of the list stays.
fn top_after_resize(before: &[Vec2], after: &[Vec2], top: f32, view: f32, current: usize) -> f32 {
    let (before, after) = (page_spans(before), page_spans(after));
    let is_visible = |(y, height): &(f32, f32)| *y < top + view && y + height > top;
    let in_middle = || before.iter().position(|(y, height)| y + height > top + view / 2.0);
    let page = before.get(current).filter(|span| is_visible(span)).map(|_| current).or_else(in_middle);
    let Some(page) = page else { return top };
    let ((old_y, old_height), (new_y, new_height)) = (before[page], after[page]);
    // A page at the top of the view grows down, one at the bottom grows up, and
    // those between them both ways. So a page that is visible as a whole stays so.
    let free = view - old_height;
    let part = if free > 0.0 { ((old_y - top) / free).clamp(0.0, 1.0) } else { 0.0 };
    let on_screen = old_y + part * old_height - top;
    let end = after.last().map_or(0.0, |(y, height)| y + height + GAP);
    (new_y + part * new_height - on_screen).clamp(0.0, (end - view).max(0.0))
}

/// The menu entries that turn "page", "3 pages" or "all pages". Returns how far, clockwise in degrees.
pub(super) fn rotate_entries(ui: &mut Ui, pages: &str) -> Option<i64> {
    let left = ui.button(format!("Rotate {pages} left")).clicked();
    let right = ui.button(format!("Rotate {pages} right")).clicked();
    if left { Some(-90) } else { right.then_some(90) }
}

/// "page" or "3 pages", for the entries of a menu.
fn pages_named(count: usize) -> String {
    if count > 1 { format!("{count} pages") } else { "page".into() }
}

fn copy_entry(ui: &mut Ui, pages: &str) -> Option<MenuEntry> {
    ui.button(format!("Copy {pages}")).clicked().then_some(MenuEntry::CopyPages)
}

/// `copied`: how many pages can be pasted, if any.
fn page_menu(ui: &mut Ui, page: ObjectId, selected: usize, pages: usize, copied: Option<usize>) -> Option<MenuEntry> {
    let text = if selected > 1 { format!("Delete {selected} pages") } else { "Delete page".into() };
    let delete = ui.add_enabled(selected < pages, egui::Button::new(text));
    let delete = delete.on_disabled_hover_text("A PDF needs at least one page.").clicked();
    let named = pages_named(selected);
    let copy = copy_entry(ui, &named);
    let paste = copied.is_some_and(|n| ui.button(format!("Paste {} after this", count_of(n))).clicked());
    let turn = rotate_entries(ui, &named);
    // If all are selected, the entries above already do that.
    let turn_all = if selected < pages { rotate_entries(ui, "all pages") } else { None };
    let size = ui.menu_button("Add empty page", size_entries).inner.flatten();
    if delete {
        Some(MenuEntry::DeletePages)
    } else if copy.is_some() {
        copy
    } else if paste {
        Some(MenuEntry::PastePages)
    } else if let Some(degrees) = turn {
        Some(MenuEntry::RotatePages(degrees))
    } else if let Some(degrees) = turn_all {
        Some(MenuEntry::RotateAllPages(degrees))
    } else {
        size.map(|size| MenuEntry::AddPageAfter(page, size))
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
    ui.painter().rect_filled(line, 2, theme::palette(ui).primary);
    Some(at)
}
