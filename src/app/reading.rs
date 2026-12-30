//! The mode for reading. Nothing on a page changes by accident: a click opens a link,
//! and dragging marks text to copy it. Only forms can still be filled in.

use super::canvas::{PlacedPage, page_under, to_page, to_screen};
use super::clipboard::copy_button;
use super::theme::{self, Sketch};
use super::{ACCENT, App, READ_MODE};
use crate::geom::{Point, quad_of};
use crate::group::Group;
use crate::scene::{Line, Scene};
use eframe::egui::{self, CursorIcon, Event, Key, PointerButton, Pos2, Shape, Stroke, Ui, vec2};
use lopdf::ObjectId;
use std::ops::Range;
use std::rc::Rc;

/// How much further away a line seems that is above or below the pointer instead of
/// beside it. So a short line is marked to its end, although a longer one is closer.
const UP_OR_DOWN: f64 = 4.0;

/// A place between two letters: the line, and how many of its units are in front.
/// The lines of a scan are counted after all others.
type Caret = (usize, usize);

/// Ranges of units in some lines, which are counted in the same way.
type Parts = Vec<(usize, Range<usize>)>;

/// Text that is marked to be copied.
#[derive(Clone, Copy)]
pub(super) struct MarkedText {
    page: ObjectId,
    /// That of the page: after a change, the lines can be others.
    version: u64,
    /// The end that stays where it is while marking.
    anchor: Caret,
    /// The end that moves.
    head: Caret,
}

/// The text next to a position.
struct Closest {
    line: usize,
    /// Where the position is along the line.
    x: f64,
    /// How far away it is, or 0 in the line.
    away: f64,
}

fn all_lines(scene: &Scene) -> impl Iterator<Item = &Line> {
    scene.lines.iter().chain(&scene.scanned_lines)
}

fn line_of(scene: &Scene, i: usize) -> &Line {
    scene.lines.get(i).unwrap_or_else(|| &scene.scanned_lines[i - scene.lines.len()])
}

/// The line closest to a point in page space.
fn closest_to(scene: &Scene, p: Point) -> Option<Closest> {
    let measure = |(i, l): (usize, &Line)| {
        let (x, y) = l.frame.invert()?.apply(p);
        let (x0, x1) = l.extent(&(0..l.units.len()));
        let beside = (x0 - x).max(x - x1).max(0.0);
        let above = (l.descent * l.size - y).max(y - l.ascent * l.size).max(0.0);
        Some(Closest { line: i, x, away: beside.hypot(UP_OR_DOWN * above) })
    };
    all_lines(scene).enumerate().filter_map(measure).min_by(|a, b| a.away.total_cmp(&b.away))
}

impl MarkedText {
    fn parts(&self, scene: &Scene) -> Parts {
        let (first, last) = (self.anchor.min(self.head), self.anchor.max(self.head));
        let part = |(i, l): (usize, &Line)| {
            let start = if i == first.0 { first.1 } else { 0 };
            let end = if i == last.0 { last.1 } else { l.units.len() };
            (i, start..end)
        };
        let all = all_lines(scene).enumerate().map(part);
        all.filter(|(i, units)| (first.0..=last.0).contains(i) && !units.is_empty()).collect()
    }
}

impl App {
    /// Switches to the mode for reading, or back to editing.
    pub(super) fn set_read_mode(&mut self, on: bool) {
        if on == self.settings.read_mode {
            return;
        }
        self.finish_edits();
        (self.selected, self.placing_text) = (None, false);
        (self.typing, self.enter_shown) = (None, None);
        self.canvas.end_drag();
        (self.canvas.menu, self.canvas.marked_text) = (None, None);
        self.settings.read_mode = on;
        self.settings.save();
    }

    pub(super) fn read_button(&mut self, ui: &mut Ui, with_name: bool) {
        let is_on = self.settings.read_mode;
        let icon = theme::sketch(Sketch::Book);
        let button = if with_name { theme::quiet((icon, "Read")) } else { theme::quiet(icon) };
        let button = button.selected(is_on).frame_when_inactive(is_on);
        let button = if with_name { ui.add(button) } else { theme::icon_only(ui, true, button, "Read") };
        let tip = if is_on { "Go back to editing" } else { "Only read, so that a click changes nothing" };
        if button.on_hover_text(format!("{tip}  {}", self.ctx.format_shortcut(&READ_MODE))).clicked() {
            self.set_read_mode(!is_on);
        }
    }

    /// The keys that have a meaning on the page.
    pub(super) fn read_keys(&mut self) {
        let (copies, pastes, cancels) = self.ctx.input(|i| {
            let has = |is_it: fn(&Event) -> bool| i.events.iter().any(is_it);
            let pastes = has(|e| matches!(e, Event::Paste(_) | Event::PasteImage(_)));
            (has(|e| matches!(e, Event::Copy)), pastes, i.key_pressed(Key::Escape))
        });
        if copies && self.sidebar.active {
            self.copy_pages();
        } else if copies {
            self.copy_marked();
        }
        if pastes {
            let keys = self.ctx.format_shortcut(&READ_MODE);
            self.notify(format!("Nothing can be pasted while reading. {keys} goes back to editing."));
        }
        // The search closes last.
        if cancels && self.canvas.marked_text.take().is_none() {
            self.close_search();
        }
    }

    /// The mouse on the pages. `on_link`: a click there opens a link.
    pub(super) fn read(&mut self, ui: &mut Ui, bg: &egui::Response, visible: &[PlacedPage], on_link: bool) {
        let is_taken = self.show_form(ui, bg, visible) || on_link;
        self.mark_by_dragging(ui, bg, visible);
        let pointer = bg.hover_pos().or(bg.interact_pointer_pos());
        if let Some(pos) = pointer.filter(|_| !is_taken) {
            if bg.triple_clicked() {
                self.mark_at(pos, visible, true);
            } else if bg.double_clicked() || bg.secondary_clicked() && self.canvas.marked_text.is_none() {
                self.mark_at(pos, visible, false);
            } else if bg.clicked() {
                self.canvas.marked_text = None;
            }
            if self.text_at(pos, visible).is_some() {
                ui.ctx().set_cursor_icon(CursorIcon::Text);
            }
        }
        self.paint_marked(ui);
        if self.canvas.marked_text.is_some() && theme::context_menu(bg).show(copy_button).is_some_and(|r| r.inner) {
            self.copy_marked();
        }
    }

    fn mark_by_dragging(&mut self, ui: &Ui, bg: &egui::Response, visible: &[PlacedPage]) {
        if bg.drag_started_by(PointerButton::Primary)
            && let Some(press) = ui.input(|i| i.pointer.press_origin())
        {
            let page = page_under(visible, press).filter(|_| self.field_at(press, visible).is_none());
            let caret = page.and_then(|page| Some((page.id, self.caret_at(press, page)?)));
            self.canvas.marked_text = None;
            if let Some((page, caret)) = caret {
                self.mark(page, caret, caret);
            }
        }
        let pos = bg.interact_pointer_pos().filter(|_| bg.dragged_by(PointerButton::Primary));
        if let (Some(marked), Some(pos)) = (self.canvas.marked_text, pos)
            && let Some(page) = self.canvas.places.iter().find(|p| p.id == marked.page).copied()
            && let Some(head) = self.caret_at(pos, page)
        {
            self.mark(marked.page, marked.anchor, head);
            let scroll = self.edge_scroll(self.page_area(), Some(pos));
            if scroll != 0.0 {
                ui.scroll_with_delta(vec2(0.0, scroll));
            }
        }
    }

    fn mark(&mut self, page: ObjectId, anchor: Caret, head: Caret) {
        let version = self.open.as_ref().map_or(0, |o| o.pdf.version(page));
        self.canvas.marked_text = Some(MarkedText { page, version, anchor, head });
    }

    /// Mark the word at a screen position or the whole line, if there is one.
    fn mark_at(&mut self, pos: Pos2, visible: &[PlacedPage], whole_line: bool) {
        self.canvas.marked_text = None;
        let Some((scene, at)) = self.text_at(pos, visible) else { return };
        let line = line_of(&scene, at.line);
        let units = if whole_line {
            0..line.units.len()
        } else {
            line.word_at(line.units.iter().position(|u| at.x < u.x1).unwrap_or(line.units.len() - 1))
        };
        self.mark(scene.page, (at.line, units.start), (at.line, units.end));
    }

    /// The text right at a screen position.
    fn text_at(&mut self, pos: Pos2, visible: &[PlacedPage]) -> Option<(Rc<Scene>, Closest)> {
        self.closest_text(pos, page_under(visible, pos)?).filter(|(_, at)| at.away == 0.0)
    }

    fn closest_text(&mut self, pos: Pos2, page: PlacedPage) -> Option<(Rc<Scene>, Closest)> {
        let scene = self.scene(page.id)?;
        let at = closest_to(&scene, to_page(&scene, page.rect, self.canvas.zoom, pos)?)?;
        Some((scene, at))
    }

    /// The place between two letters closest to a screen position.
    fn caret_at(&mut self, pos: Pos2, page: PlacedPage) -> Option<Caret> {
        let (scene, at) = self.closest_text(pos, page)?;
        let units = &line_of(&scene, at.line).units;
        let in_front = units.iter().position(|u| at.x < (u.x0 + u.x1) / 2.0);
        Some((at.line, in_front.unwrap_or(units.len())))
    }

    /// What is marked, unless its page has changed since.
    fn marked_parts(&mut self) -> Option<(Rc<Scene>, Parts)> {
        let marked = self.canvas.marked_text?;
        let pdf = &self.open.as_ref()?.pdf;
        if pdf.version(marked.page) != marked.version || !pdf.pages().contains(&marked.page) {
            self.canvas.marked_text = None;
            return None;
        }
        let scene = self.scene(marked.page)?;
        let parts = marked.parts(&scene);
        Some((scene, parts))
    }

    fn paint_marked(&mut self, ui: &Ui) {
        let Some((scene, parts)) = self.marked_parts() else { return };
        let Some(page) = self.canvas.places.iter().find(|p| p.id == scene.page) else { return };
        let m = to_screen(&scene, page.rect, self.canvas.zoom);
        for (i, units) in parts {
            let l = line_of(&scene, i);
            let (x0, x1) = l.extent(&units);
            let quad = quad_of(&l.frame, x0, l.descent * l.size, x1, l.ascent * l.size);
            let corners = quad.map(|p| m.apply(p)).map(|(x, y)| Pos2::new(x as f32, y as f32));
            ui.painter().add(Shape::convex_polygon(corners.to_vec(), ACCENT.gamma_multiply(0.3), Stroke::NONE));
        }
    }

    fn copy_marked(&mut self) {
        let Some((scene, parts)) = self.marked_parts().filter(|(_, parts)| !parts.is_empty()) else { return };
        let (text, scanned): (Parts, Parts) = parts.into_iter().partition(|(line, _)| *line < scene.lines.len());
        let own = Group { text, ..Group::default() };
        let mut all = vec![own.text(&scene)];
        for (line, units) in &scanned {
            let text: String = line_of(&scene, *line).units[units.clone()].iter().map(|u| &u.text[..]).collect();
            all.push(text.trim().into());
        }
        all.retain(|text| !text.is_empty());
        let text = all.join("\n");
        if text.is_empty() {
            self.error(anyhow::anyhow!("This PDF does not say which letters this text contains, so it cannot be copied."));
            return;
        }
        // Text of a scan is invisible, so it has no look to paste.
        self.copied_text = None;
        if scanned.is_empty() {
            self.remember_look(&text, &scene, &own.text);
        }
        self.ctx.copy_text(text);
    }
}
