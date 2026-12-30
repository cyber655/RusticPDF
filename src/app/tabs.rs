//! The open files, each in a tab of its own. A tab without a file shows the start
//! page, and there is always at least one tab.
//!
//! The rest of the app only knows the file in view: everything about it is in the
//! fields of [`App`]. Another tab gets there by swapping these fields.

use super::canvas::CanvasState;
use super::recognize::Recognition;
use super::search::Search;
use super::sidebar::SidebarState;
use super::text_box::KnownSides;
use super::textures::Textures;
use super::theme::{self, icons};
use super::{App, NEW_TAB, Next, OpenFile, Selected, platform};
use crate::pdfium::Engine;
use crate::scene::Scene;
use eframe::egui::{
    self, Color32, CornerRadius, Event, Key, Modifiers, PointerButton, Rangef, RawInput, Rect, Response, Role, Sense,
    StrokeKind, Ui, Vec2, ViewportCommand, WidgetInfo, pos2,
    text::{LayoutJob, TextWrapping},
    vec2,
};
use lopdf::ObjectId;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const WIDEST: f32 = 220.0;
/// Narrower tabs have no cross, unless they are in view.
const CROSS_FROM: f32 = 70.0;
const GAP: f32 = 6.0;
const HEIGHT: f32 = 30.0;
/// Between the tabs and the top of the window.
const ABOVE: i8 = 6;
/// How far the tab in view gets wider at the bottom.
const CURVE: f32 = 7.0;
/// Stays empty behind the tabs, so that the window can always be dragged there.
const HANDLE: f32 = 48.0;
/// The room for the three buttons of a window on a Mac, and what is left of them.
const MAC_BUTTONS: i8 = 88;
const BEFORE_BUTTONS: f32 = 14.0;
/// The width of each of the three buttons on Windows, as in other windows.
pub(super) const WINDOWS_BUTTON: f32 = 46.0;
/// With ⌘ or Ctrl, they lead to the first nine tabs.
const NUMBERS: [Key; 9] =
    [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];

/// What belongs to a file. For the tab in view, that is in the fields of [`App`]
/// with the same names instead, and this is empty.
pub(super) struct Tab {
    open: Option<OpenFile>,
    textures: Textures,
    scenes: HashMap<ObjectId, (u64, Rc<Scene>)>,
    known_sides: KnownSides,
    selected: Option<Selected>,
    canvas: CanvasState,
    sidebar: SidebarState,
    search: Option<Search>,
    recognition: Option<Recognition>,
}

impl Tab {
    pub(super) fn empty(engine: &Engine) -> Self {
        Self {
            open: None,
            textures: Textures::new(engine.clone()),
            scenes: HashMap::new(),
            known_sides: KnownSides::default(),
            selected: None,
            canvas: CanvasState::default(),
            sidebar: SidebarState::default(),
            search: None,
            recognition: None,
        }
    }
}

/// What was clicked in the row of tabs.
enum Choice {
    Show(usize),
    Close(usize),
    New,
}

impl App {
    pub(super) fn file(&self, tab: usize) -> Option<&OpenFile> {
        if tab == self.active { self.open.as_ref() } else { self.tabs.get(tab)?.open.as_ref() }
    }

    fn files(&self) -> impl Iterator<Item = &OpenFile> {
        (0..self.tabs.len()).filter_map(|tab| self.file(tab))
    }

    /// The files of all tabs, without new ones that were never saved.
    pub fn open_paths(&self) -> Vec<PathBuf> {
        self.files().filter(|f| !f.is_new).map(|f| f.path.clone()).collect()
    }

    /// A name for a new file that no other tab has.
    pub(super) fn unused_name(&self) -> String {
        let is_taken = |name: &String| self.files().any(|f| f.name() == *name);
        let numbered = (2..).map(|n| format!("Untitled {n}.pdf"));
        std::iter::once("Untitled.pdf".into()).chain(numbered).find(|name| !is_taken(name)).unwrap_or_default()
    }

    /// The tab that shows this file, if it is open.
    pub(super) fn tab_with(&self, path: &Path) -> Option<usize> {
        let real = path.canonicalize().ok();
        let is_same = |f: &OpenFile| f.path == path || real.is_some() && f.path.canonicalize().ok() == real;
        (0..self.tabs.len()).find(|tab| self.file(*tab).is_some_and(|f| !f.is_new && is_same(f)))
    }

    /// A file whose unsaved changes would be lost. Those that were given up do not
    /// count, and the one in view comes first.
    pub(super) fn unsaved_tab(&self, next: Next) -> Option<usize> {
        let is_unsaved =
            |tab: &usize| !self.given_up.contains(tab) && self.file(*tab).is_some_and(|f| f.pdf.is_dirty());
        match next {
            Next::Close(tab) => Some(tab).filter(is_unsaved),
            Next::Quit | Next::Restart => (self.active..self.tabs.len()).chain(0..self.active).find(is_unsaved),
        }
    }

    // ---- switching -------------------------------------------------------

    /// Exchange the fields of the app with what is in a tab.
    fn swap_with(&mut self, tab: usize) {
        use std::mem::swap;
        let tab = &mut self.tabs[tab];
        swap(&mut self.open, &mut tab.open);
        swap(&mut self.textures, &mut tab.textures);
        swap(&mut self.scenes, &mut tab.scenes);
        swap(&mut self.known_sides, &mut tab.known_sides);
        swap(&mut self.selected, &mut tab.selected);
        swap(&mut self.canvas, &mut tab.canvas);
        swap(&mut self.sidebar, &mut tab.sidebar);
        swap(&mut self.search, &mut tab.search);
        swap(&mut self.recognition, &mut tab.recognition);
    }

    /// End everything in progress and put the file in view into its tab. The
    /// fields of the app are empty after this.
    fn leave_tab(&mut self) {
        self.finish_edits();
        // Otherwise a number that is still being typed would be applied to what is
        // selected in the next file.
        (self.selected, self.placing_text) = (None, false);
        (self.typing, self.toolbar_typed, self.enter_shown) = (None, None, None);
        (self.paste_target, self.matches_until) = (None, None);
        (self.size_window, self.link_window, self.save_window) = (None, None, None);
        self.panel_shown = None;
        self.sidebar.dragging = false;
        self.canvas.end_drag();
        self.ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        egui::Popup::close_all(&self.ctx);
        self.swap_with(self.active);
        self.ctx.request_repaint();
    }

    pub fn go_to_tab(&mut self, tab: usize) {
        if tab != self.active && tab < self.tabs.len() {
            self.leave_tab();
            self.active = tab;
            self.swap_with(tab);
        }
    }

    /// Show the start page in a new tab behind the others.
    pub(super) fn new_tab(&mut self) {
        self.leave_tab();
        self.active = self.tabs.len();
        self.tabs.push(Tab::empty(&self.engine));
    }

    /// Show a file that was just opened. It takes the place of the start page, or
    /// else gets a new tab.
    pub(super) fn show_in_tab(&mut self, file: OpenFile) {
        if self.open.is_some() {
            self.new_tab();
        } else {
            // The zoom may have been changed there.
            self.leave_tab();
            self.tabs[self.active] = Tab::empty(&self.engine);
        }
        self.open = Some(file);
    }

    /// The start page stays if there is nothing else.
    pub(super) fn can_close(&self) -> bool {
        self.open.is_some() || self.tabs.len() > 1
    }

    /// Close a tab without asking. The next one takes its place, or the start page.
    pub(super) fn close_tab(&mut self, tab: usize) {
        if tab != self.active {
            self.tabs.remove(tab);
            if tab < self.active {
                self.active -= 1;
            }
            return;
        }
        self.leave_tab();
        self.tabs.remove(tab);
        if self.tabs.is_empty() {
            self.tabs.push(Tab::empty(&self.engine));
        }
        self.active = tab.min(self.tabs.len() - 1);
        self.swap_with(self.active);
    }

    /// The tab that the keys pressed in this frame lead to.
    pub(super) fn tab_for_keys(&self) -> Option<usize> {
        let count = self.tabs.len();
        if count < 2 {
            return None;
        }
        let hit = |modifiers: Modifiers, key: Key| self.ctx.input_mut(|i| i.consume_key(modifiers, key));
        // The longer shortcut first: the other one would also match it.
        if hit(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::Tab) {
            return Some((self.active + count - 1) % count);
        }
        if hit(Modifiers::CTRL, Key::Tab) {
            return Some((self.active + 1) % count);
        }
        NUMBERS.iter().position(|key| hit(Modifiers::COMMAND, *key))
    }

    /// Go on recognizing the text in the files that are not in view, and saving them.
    pub(super) fn update_other_tabs(&mut self) {
        let in_view = self.active;
        for tab in 0..self.tabs.len() {
            let is_saving = self.is_saving(std::iter::once(tab));
            if tab == in_view || self.tabs[tab].recognition.is_none() && !is_saving {
                continue;
            }
            self.swap_with(in_view);
            self.active = tab;
            self.swap_with(tab);
            if self.recognition.is_some() {
                self.update_recognition();
                // Once it has ended, there is a message about it.
                if self.recognition.is_none()
                    && let (Some(message), Some(open)) = (&mut self.message, &self.open)
                {
                    message.text = format!("“{}”: {}", open.name(), message.text);
                }
            }
            self.update_saving();
            self.swap_with(tab);
            self.active = in_view;
            self.swap_with(in_view);
        }
    }

    // ---- the row of tabs -------------------------------------------------

    /// Whether files that are being dragged are over the tabs.
    pub(super) fn is_drop_on_tabs(&self) -> bool {
        platform::drop_position(&self.ctx).is_some_and(|p| self.tabs_area.contains(p))
    }

    /// The tabs above the toolbar.
    pub(super) fn tab_bar(&mut self, ui: &mut Ui) {
        let palette = theme::palette(ui);
        let in_title_bar = self.has_tabs_in_title_bar();
        if in_title_bar {
            // First, so that the tabs are above it and get their clicks.
            self.title_bar(ui);
        }
        let left = if in_title_bar && cfg!(target_os = "macos") { MAC_BUTTONS } else { 8 };
        let margin = egui::Margin { left, right: 8, top: ABOVE, bottom: 0 };
        let frame = egui::Frame::new().fill(palette.desk).inner_margin(margin);
        // No line below: the tab in view and the toolbar are one surface.
        let panel = egui::Panel::top("tabs").frame(frame).show_separator_line(false);
        let bar = panel.show(ui, |ui| {
            ui.spacing_mut().interact_size.y = HEIGHT;
            ui.horizontal(|ui| self.tab_row(ui))
        });
        self.tabs_area = bar.response.rect;
        #[cfg(windows)]
        self.show_window_buttons(ui, bar.inner.response.rect.right());
        if self.ctx.input(|i| !i.raw.hovered_files.is_empty()) && self.is_drop_on_tabs() {
            ui.painter().rect_stroke(self.tabs_area.shrink(1.0), 4, (2.0, palette.primary), StrokeKind::Inside);
        }
        match bar.inner.inner {
            Some(Choice::Show(tab)) => self.go_to_tab(tab),
            Some(Choice::Close(tab)) => self.start(Next::Close(tab)),
            Some(Choice::New) => self.new_tab(),
            None => {}
        }
    }

    fn tab_row(&self, ui: &mut Ui) -> Option<Choice> {
        ui.spacing_mut().item_spacing.x = GAP;
        // The more there are, the narrower they get, so that all of them and the
        // button behind them stay visible.
        let has_buttons = cfg!(windows) && self.has_tabs_in_title_bar();
        let buttons = if has_buttons { 3.0 * WINDOWS_BUTTON } else { 0.0 };
        let room = ui.available_width() - theme::HEIGHT - GAP - HANDLE - buttons;
        let width = (room / self.tabs.len() as f32 - GAP).floor().clamp(1.0, WIDEST);
        let mut choice = None;
        for tab in 0..self.tabs.len() {
            let file = self.file(tab);
            let can_close = file.is_some() || self.tabs.len() > 1;
            let (rect, r) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::click());
            choice = choice.or(show_tab(ui, file, tab, tab == self.active, can_close, r));
            // The shape of the tab in view is enough to tell it from the others.
            if tab != self.active && tab + 1 != self.active {
                let line = rect.y_range().shrink(8.0);
                ui.painter().vline(rect.right() + GAP / 2.0, line, (1.0, theme::palette(ui).page_border));
            }
        }
        let tip = format!("Open a new tab  {}", self.ctx.format_shortcut(&NEW_TAB));
        if theme::icon_button(ui, true, icons::PLUS, "Open a new tab").on_hover_text(tip).clicked() {
            choice = Some(Choice::New);
        }
        choice
    }

    // ---- the title bar ---------------------------------------------------

    /// Not on Linux, where every desktop has its own kind of title bar. There is none
    /// in full screen mode.
    pub(super) fn has_tabs_in_title_bar(&self) -> bool {
        let is_possible = cfg!(any(target_os = "macos", windows));
        is_possible && self.window.as_ref().is_some_and(|w| w.fullscreen().is_none())
    }

    /// Where no tab is, the row does what a title bar does. On Windows, that is only
    /// needed between the tabs, see `window_frame`.
    fn title_bar(&mut self, ui: &Ui) {
        let bar = ui.interact(self.tabs_area, ui.scope_id().with("title_bar"), Sense::CLICK | Sense::DRAG);
        if bar.double_clicked()
            && let Some(window) = &self.window
        {
            self.ctx.send_viewport_cmd(ViewportCommand::Maximized(!window.is_maximized()));
        }
        if bar.drag_started_by(PointerButton::Primary) {
            self.ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            self.is_window_dragged = cfg!(target_os = "macos");
        }
    }

    /// macOS may not tell that the mouse button was released after the window was
    /// dragged. Without this, the next click would still belong to that.
    pub(super) fn end_window_drag(&mut self, input: &mut RawInput) {
        if self.is_window_dragged && !platform::is_mouse_down() {
            self.is_window_dragged = false;
            let (pos, modifiers) = self.ctx.input(|i| (i.pointer.latest_pos().unwrap_or_default(), i.modifiers));
            let button = PointerButton::Primary;
            input.events.insert(0, Event::PointerButton { pos, button, pressed: false, modifiers });
        }
    }

    /// Put the buttons of the window in one line with the tabs. macOS moves them
    /// back now and then, so this is needed in every frame.
    pub(super) fn place_window_buttons(&self, frame: &eframe::Frame) {
        if self.has_tabs_in_title_bar() {
            let line = Rangef::new(self.tabs_area.top() + f32::from(ABOVE), self.tabs_area.bottom());
            frame.set_traffic_lights_position(&self.ctx, line, BEFORE_BUTTONS);
        }
    }
}

/// The tab in view stands on the toolbar and gets wider there, in a curve on both sides.
fn paint_active(ui: &Ui, tab: Rect) {
    let palette = theme::palette(ui);
    ui.painter().rect_filled(tab, CornerRadius { nw: 9, ne: 9, sw: 0, se: 0 }, palette.surface);
    for (x, outside) in [(tab.left(), tab.left() - CURVE), (tab.right(), tab.right() + CURVE)] {
        let center = pos2(outside, tab.bottom() - CURVE);
        let corner = Rect::from_two_pos(center, pos2(x, tab.bottom()));
        let painter = ui.painter().with_clip_rect(corner);
        painter.rect_filled(corner, 0, palette.surface);
        painter.circle_filled(center, CURVE, palette.desk);
    }
}

/// The name on a tab, cut off at `right` if it is too long.
fn paint_name(ui: &Ui, tab: Rect, right: f32, name: String, color: Color32) {
    let left = tab.left() + 10.0;
    let mut job = LayoutJob::simple_singleline(name, theme::medium(12.5), color);
    job.wrap = TextWrapping::truncate_at_width((right - left).max(0.0));
    let text = ui.painter().layout_job(job);
    ui.painter().galley(pos2(left, tab.center().y - text.size().y / 2.0), text, color);
}

/// Without a file, it is the one of a start page. Unsaved changes are a dot in the
/// place of the cross.
fn show_tab(
    ui: &Ui,
    file: Option<&OpenFile>,
    tab: usize,
    is_active: bool,
    can_close: bool,
    r: Response,
) -> Option<Choice> {
    let palette = theme::palette(ui);
    let (name, rect) = (file.map_or("New tab".into(), OpenFile::name), r.rect);
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, is_active, &name));
    let cross = Rect::from_center_size(pos2(rect.right() - 15.0, rect.center().y), Vec2::splat(18.0));
    let has_cross = can_close && (is_active || rect.width() > CROSS_FROM);
    let close = has_cross.then(|| ui.interact(cross, r.id.with("close"), Sense::click()));

    let is_hovered = ui.rect_contains_pointer(rect);
    if is_active {
        paint_active(ui, rect);
    } else if is_hovered {
        ui.painter().rect_filled(rect.shrink2(vec2(0.0, 2.0)), 7, palette.surface.gamma_multiply(0.5));
    }
    let color = if is_active { palette.strong } else { palette.weak };
    let right = if has_cross { cross.left() - 2.0 } else { rect.right() - 4.0 };
    paint_name(ui, rect, right, name.clone(), color);

    if let Some(close) = &close {
        close.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Close {name}")));
        if file.is_some_and(|f| f.pdf.is_dirty()) && !is_hovered {
            ui.painter().circle_filled(cross.center(), 3.5, color);
        } else if is_active || is_hovered {
            if close.hovered() {
                ui.painter().rect_filled(cross, 5, palette.field_pressed);
            }
            for end in [vec2(3.5, 3.5), vec2(3.5, -3.5)] {
                ui.painter().line_segment([cross.center() - end, cross.center() + end], (1.4, color));
            }
        }
    }
    let r = match file {
        Some(file) if file.is_new => r.on_hover_text("Not saved yet"),
        Some(file) => r.on_hover_text(file.path.display().to_string()),
        None => r,
    };
    if close.is_some_and(|c| c.clicked()) || can_close && r.middle_clicked() {
        Some(Choice::Close(tab))
    } else {
        r.clicked().then_some(Choice::Show(tab))
    }
}
