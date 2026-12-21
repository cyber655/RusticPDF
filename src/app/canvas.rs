//! The page view: scrolling, selecting, dragging handles and typing.

use super::{ACCENT, App, Selected};
use crate::edit::{self, Notes};
use crate::geom::{Affine, Quad, quad_center, quad_contains};
use crate::scene::{Granularity, Scene, Selection};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Shape, Stroke,
    Ui, Vec2, vec2,
};
use lopdf::ObjectId;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

pub struct CanvasState {
    /// Screen points per PDF point.
    pub zoom: f32,
    pub fit: bool,
    /// The page whose width is fitted. Follows the page in view, but only when
    /// the user moves: fitting itself can bring another page into view.
    fit_page: usize,
    /// Index of the page in view.
    pub current: usize,
    pub go_to: Option<ObjectId>,
    pub near_thumbs: HashSet<ObjectId>,
    zoom_request: f32,
    offset: Vec2,
    scroll_id: Option<egui::Id>,
    /// How much wider the content is than the view. None until a new file has
    /// been placed.
    overhang: Option<f32>,
    drag: Option<Drag>,
    /// Pointer position up to which the drag has been applied.
    drag_from: Pos2,
    /// Visible pages and where they are on screen.
    visible: Vec<(ObjectId, Rect)>,
    /// The part of the window the pages are shown in.
    area: Rect,
}

impl Default for CanvasState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            fit: true,
            fit_page: 0,
            current: 0,
            go_to: None,
            near_thumbs: HashSet::new(),
            zoom_request: 1.0,
            offset: Vec2::ZERO,
            scroll_id: None,
            overhang: None,
            drag: None,
            drag_from: Pos2::ZERO,
            visible: vec![],
            area: Rect::ZERO,
        }
    }
}

impl CanvasState {
    pub fn zoom_by(&mut self, factor: f32) {
        self.zoom_request *= factor;
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Move { total: (f64, f64) },
    /// `raw`: angle in page space, before snapping.
    Rotate { center: (f64, f64), raw: f64, before: f64 },
    Scale { anchor: (f64, f64), corner: (f64, f64) },
}

/// Typing directly on the page. An invisible text field does the actual text
/// editing (keyboard, clipboard, accents); the page shows the result.
pub struct TextEditor {
    page: ObjectId,
    /// The page before typing began; every keystroke is applied to this.
    scene: Rc<Scene>,
    line: usize,
    text: String,
    /// Position in front of each character, along the baseline.
    carets: Vec<f64>,
    notes: Notes,
    field: egui::Id,
    /// Cursor movement by mouse: fixed end and moving end.
    set_cursor: Option<(usize, usize)>,
    mouse_anchor: Option<usize>,
    /// Restarts the blinking whenever the cursor moves.
    last_cursor: (usize, usize),
    moved_at: f64,
}

impl TextEditor {
    /// The edited line as it is now, slightly widened so it is easy to hit.
    fn quad(&self) -> Quad {
        let l = &self.scene.lines[self.line];
        let (x0, x1) = (self.carets[0], self.carets[self.carets.len() - 1]);
        let pad = 0.15 * l.size;
        crate::geom::quad_of(&l.frame, x0 - pad, l.descent * l.size, x1.max(x0) + pad, l.ascent * l.size)
    }

    /// Character boundary closest to a point on the page.
    fn index_at(&self, p: (f64, f64)) -> usize {
        let Some(m) = self.scene.lines[self.line].frame.invert() else { return 0 };
        let x = m.apply(p).0;
        let near = |c: &(usize, &f64)| (c.1 - x).abs();
        self.carets.iter().enumerate().min_by(|a, b| near(a).total_cmp(&near(b))).map_or(0, |(i, _)| i)
    }

    /// The word (or gap) around a character boundary.
    fn word_at(&self, i: usize) -> (usize, usize) {
        let chars: Vec<char> = self.text.chars().collect();
        let Some(c) = chars.get(i).or(chars.last()) else { return (0, 0) };
        let same = |d: &char| d.is_alphanumeric() == c.is_alphanumeric() && d.is_whitespace() == c.is_whitespace();
        let i = i.min(chars.len() - 1);
        let start = chars[..i].iter().rposition(|d| !same(d)).map_or(0, |k| k + 1);
        let end = chars[i..].iter().position(|d| !same(d)).map_or(chars.len(), |k| i + k);
        (start, end)
    }
}

const MARGIN: f32 = 28.0;
const PAGE_GAP: f32 = 18.0;
/// The page at this fraction of the view's height counts as the current one.
const CURRENT_LINE: f32 = 0.4;
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 16.0;
const KNOB: f32 = 6.0;
const KNOB_DISTANCE: f32 = 26.0;

/// Page positions in the scrolled content.
struct Layout {
    rects: Vec<Rect>,
    size: Vec2,
}

impl Layout {
    fn new(sizes: &[(f64, f64)], zoom: f32, view: Vec2) -> Self {
        let widest = sizes.iter().map(|s| s.0 as f32 * zoom).fold(0.0, f32::max);
        let width = (widest + 2.0 * MARGIN).max(view.x);
        // Pages that fit into the view as a whole are centered vertically, too.
        let gaps = PAGE_GAP * sizes.len().saturating_sub(1) as f32;
        let height = sizes.iter().map(|s| s.1 as f32 * zoom).sum::<f32>() + gaps + 2.0 * MARGIN;
        let mut y = MARGIN + (view.y - height).max(0.0) / 2.0;
        let rects: Vec<Rect> = sizes
            .iter()
            .map(|(w, h)| {
                let s = vec2(*w as f32, *h as f32) * zoom;
                let r = Rect::from_min_size(Pos2::new((width - s.x) / 2.0, y), s);
                y += s.y + PAGE_GAP;
                r
            })
            .collect();
        Self { rects, size: vec2(width, height.max(view.y)) }
    }

    /// Page closest to a height.
    fn at(&self, y: f32) -> usize {
        self.rects.iter().position(|r| y < r.bottom() + PAGE_GAP / 2.0).unwrap_or(self.rects.len() - 1)
    }
}

impl App {
    /// Screen position of a point on a visible page.
    pub fn screen_pos(&self, page: ObjectId, p: (f64, f64)) -> Option<Pos2> {
        let (_, rect) = self.canvas.visible.iter().find(|(q, _)| *q == page)?;
        let v = self.open.as_ref()?.pdf.page_box(page).to_view().apply(p);
        Some(rect.min + vec2(v.0 as f32, v.1 as f32) * self.canvas.zoom)
    }

    /// Where a visible page is on screen.
    pub fn page_rect(&self, page: ObjectId) -> Option<Rect> {
        self.canvas.visible.iter().find(|(q, _)| *q == page).map(|(_, r)| *r)
    }

    /// The part of the window the pages are shown in.
    pub fn page_area(&self) -> Rect {
        self.canvas.area
    }

    pub(super) fn show_canvas(&mut self, ui: &mut Ui) {
        let area = ui.max_rect();
        self.canvas.area = area;
        let Some(open) = &self.open else { return };
        let pages = open.pdf.pages().to_vec();
        let sizes: Vec<_> = pages.iter().map(|p| open.pdf.page_box(*p).size()).collect();

        // Zoom, keeping the point under the pointer where it is.
        let old_zoom = self.canvas.zoom;
        let mut zoom = old_zoom * std::mem::replace(&mut self.canvas.zoom_request, 1.0);
        let pointer = self.ctx.input(|i| i.pointer.hover_pos()).filter(|p| area.contains(*p));
        if pointer.is_some() {
            zoom *= self.ctx.input(|i| i.zoom_delta());
        }
        if zoom != old_zoom {
            self.canvas.fit = false;
        }
        if self.canvas.fit {
            let page = self.canvas.fit_page.min(sizes.len() - 1);
            zoom = (area.width() - 2.0 * MARGIN - 8.0) / sizes[page].0 as f32;
            zoom = zoom.min(2.0);
        }
        zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let mut jump = None;
        let layout = Layout::new(&sizes, zoom, area.size());
        if zoom != old_zoom {
            let before = Layout::new(&sizes, old_zoom, area.size());
            let focus = match pointer {
                // Fitting keeps the page in view in view.
                _ if self.canvas.fit => vec2(0.0, area.height() * CURRENT_LINE),
                Some(p) => p - area.min,
                None => area.size() / 2.0,
            };
            let at = (self.canvas.offset + focus).to_pos2();
            let i = before.at(at.y);
            let relative = (at - before.rects[i].min) / before.rects[i].size();
            let mut j = layout.rects[i].min.to_vec2() + relative * layout.rects[i].size() - focus;
            if self.canvas.fit && self.canvas.offset.y < before.rects[0].top() {
                j.y = 0.0;
            }
            jump = Some(j);
            self.canvas.zoom = zoom;
        }
        // Pages are centered in the content, so the content has to be centered
        // in the view: for a new file, and when a wider page is added.
        let overhang = layout.size.x - area.width();
        match self.canvas.overhang.replace(overhang) {
            None => jump = Some(vec2(overhang / 2.0, 0.0)),
            Some(_) if jump.is_some() && self.canvas.fit => jump = jump.map(|j| vec2(overhang / 2.0, j.y)),
            Some(before) if jump.is_none() && before != overhang => {
                jump = Some(self.canvas.offset + vec2((overhang - before) / 2.0, 0.0));
            }
            Some(_) => {}
        }
        if let Some(i) = self.canvas.go_to.take().and_then(|p| pages.iter().position(|q| *q == p)) {
            let x = jump.map_or(self.canvas.offset.x, |j| j.x);
            jump = Some(vec2(x, layout.rects[i].top() - PAGE_GAP));
            self.canvas.fit_page = i;
        }

        let mut scroll = egui::ScrollArea::both().auto_shrink(false);
        if let Some(j) = jump {
            scroll = scroll.scroll_offset(j.max(Vec2::ZERO));
            // A scroll animation that is still running aims at the old place.
            if let Some(id) = self.canvas.scroll_id {
                egui::containers::scroll_area::State::default().store(&self.ctx, id);
            }
        }
        let out = scroll.show_viewport(ui, |ui, viewport| {
            ui.set_min_size(layout.size);
            let origin = ui.min_rect().min;
            let background = ui.interact(ui.clip_rect(), ui.scope_id().with("background"), Sense::click_and_drag());
            let mut near = HashSet::new();
            let mut visible = vec![];
            for (i, page) in pages.iter().enumerate() {
                let rect = layout.rects[i].translate(origin.to_vec2());
                if ui.is_rect_visible(rect.expand(1000.0)) {
                    near.insert(*page);
                }
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                visible.push((*page, rect));
                ui.painter().rect_filled(rect, 0, Color32::WHITE);
                if let Some(open) = &self.open {
                    self.textures.page(ui, &open.pdf, *page, rect);
                }
                ui.painter().rect_stroke(rect, 0, (1.0, Color32::from_gray(150)), egui::StrokeKind::Outside);
            }
            self.textures.retain(&near, &self.canvas.near_thumbs);
            self.canvas.current = layout.at(viewport.top() + viewport.height() * CURRENT_LINE);
            self.interact(ui, &background, &visible);
            self.canvas.visible = visible;
        });
        self.canvas.scroll_id = Some(out.id);
        let offset = out.state.clamped_offset();
        if !self.canvas.fit || (jump.is_none() && offset != self.canvas.offset) {
            self.canvas.fit_page = self.canvas.current;
        }
        self.canvas.offset = offset;
    }

    // ---- selecting and dragging ------------------------------------------

    fn interact(&mut self, ui: &mut Ui, bg: &egui::Response, visible: &[(ObjectId, Rect)]) {
        // While typing, the mouse places the cursor. A click anywhere else
        // finishes the text and then counts as a normal click.
        if bg.is_pointer_button_down_on() {
            self.sidebar.leave();
        }
        if self.editor.is_some() && self.type_text(ui, bg, visible) {
            return;
        }
        let zoom = self.canvas.zoom as f64;
        let pointer = bg.hover_pos().or(bg.interact_pointer_pos());
        let on_page = |pos: Pos2| visible.iter().find(|(_, r)| r.contains(pos)).copied();

        // Page space → screen for the page of the selection.
        let selected_page = self.selected.as_ref().map(|s| s.page);
        let rect = visible.iter().find(|(p, _)| Some(*p) == selected_page).map(|(_, r)| *r);
        let mut handles = None;
        if let (Some(page), Some(rect)) = (selected_page, rect)
            && let Some(scene) = self.scene(page)
        {
            let to_screen = scene
                .page_box
                .to_view()
                .then(&Affine::scale(zoom, zoom))
                .then(&Affine::translate(rect.min.x as f64, rect.min.y as f64));
            handles = self.placement().map(|p| (Handles::new(&p.quad, &to_screen), to_screen));
        }

        // Start a drag: on a handle, on the selection, or on something new.
        let press = ui.input(|i| i.pointer.press_origin());
        if bg.drag_started_by(PointerButton::Primary)
            && let Some(press) = press
        {
            // Not the current position: a drag is only recognized after a few
            // pixels, and those must not get lost.
            self.canvas.drag_from = press;
            let grabbed = handles.as_ref().and_then(|(h, m)| h.grab(press, m));
            self.canvas.drag = grabbed;
            if grabbed.is_none() {
                self.finish_edits();
                self.selected = self.pick(press, on_page(press));
                self.canvas.drag = self.selected.is_some().then_some(Drag::Move { total: (0.0, 0.0) });
            }
            let angle = self.placement().map(|p| p.angle);
            if let (Some(Drag::Rotate { before, .. }), Some(angle)) = (&mut self.canvas.drag, angle) {
                *before = angle;
            }
        }
        if bg.dragged_by(PointerButton::Primary)
            && let (Some(drag), Some(now)) = (self.canvas.drag, bg.interact_pointer_pos())
        {
            // A drag may begin on something selected in this very frame.
            let page = self.selected.as_ref().map(|s| s.page);
            let rect = visible.iter().find(|(p, _)| Some(*p) == page).map(|(_, r)| *r);
            if let (Some(page), Some(rect)) = (page, rect)
                && let Some(scene) = self.scene(page)
            {
                let to_page = |p: Pos2| to_page(&scene, rect, self.canvas.zoom, p);
                let from = std::mem::replace(&mut self.canvas.drag_from, now);
                if from != now
                    && let (Some(a), Some(b)) = (to_page(from), to_page(now))
                {
                    self.drag_to(drag, a, b);
                }
            }
        }
        if bg.drag_stopped() {
            self.canvas.drag = None;
            self.finish_adjust();
        }

        if bg.clicked() || bg.double_clicked() {
            let hit = pointer.and_then(|p| self.pick(p, on_page(p)));
            let is_text = matches!(hit, Some(Selected { sel: Selection::Text { .. }, .. }));
            if is_text && hit == self.selected {
                // Second click on the same text: start typing right there.
                let at = pointer.and_then(|p| Some((p, on_page(p)?.1)));
                self.edit_text_at(at);
            } else {
                self.finish_edits();
                // The click may have ended an edit that moved things around.
                self.selected = pointer.and_then(|p| self.pick(p, on_page(p)));
            }
        }

        // Outline what a click would select.
        let idle = self.canvas.drag.is_none();
        if let Some(pos) = pointer.filter(|_| idle) {
            let over_handle = handles.as_ref().and_then(|(h, m)| h.grab(pos, m));
            match over_handle {
                Some(Drag::Rotate { .. }) => ui.ctx().set_cursor_icon(CursorIcon::Grab),
                Some(Drag::Scale { .. }) => ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe),
                _ => {
                    if let Some(hit) = self.pick(pos, on_page(pos))
                        && let Some(scene) = self.scene(hit.page)
                        && let Some((_, rect)) = on_page(pos)
                    {
                        ui.ctx().set_cursor_icon(CursorIcon::Move);
                        let m = scene.page_box.to_view().then(&Affine::scale(zoom, zoom));
                        let quad = scene.quad(&hit.sel).map(|p| m.apply(p));
                        let points = quad.map(|(x, y)| rect.min + vec2(x as f32, y as f32));
                        let stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.6));
                        ui.painter().add(Shape::closed_line(points.to_vec(), stroke));
                    }
                }
            }
        }

        if let Some((_, m)) = handles
            && let Some(p) = self.placement()
        {
            let h = Handles::new(&p.quad, &m);
            h.paint(ui);
            if matches!(self.canvas.drag, Some(Drag::Rotate { .. })) {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                let label = format!("{:.1}°", p.angle);
                let at = h.knob + vec2(14.0, -14.0);
                let font = FontId::proportional(14.0);
                let galley = ui.painter().layout_no_wrap(label, font, Color32::WHITE);
                let back = Align2::LEFT_BOTTOM.anchor_size(at, galley.size()).expand(5.0);
                ui.painter().rect_filled(back, 4, Color32::from_gray(40));
                ui.painter().galley(back.min + Vec2::splat(5.0), galley, Color32::WHITE);
            }
        }
    }

    fn pick(&mut self, pos: Pos2, page: Option<(ObjectId, Rect)>) -> Option<Selected> {
        let (page, rect) = page?;
        let scene = self.scene(page)?;
        let p = to_page(&scene, rect, self.canvas.zoom, pos)?;
        let slack = 2.0 / self.canvas.zoom as f64;
        scene.hit(p, self.granularity, slack).map(|sel| Selected { page, sel })
    }

    /// Continue a drag from page point `a` to `b`.
    fn drag_to(&mut self, drag: Drag, a: (f64, f64), b: (f64, f64)) {
        let mods = self.ctx.input(|i| i.modifiers);
        // Alt slows everything down for fine work.
        let fine = if mods.alt { 0.1 } else { 1.0 };
        match drag {
            Drag::Move { mut total } => {
                total.0 += (b.0 - a.0) * fine;
                total.1 += (b.1 - a.1) * fine;
                self.canvas.drag = Some(Drag::Move { total });
                // Shift keeps the movement on one axis.
                let t = match mods.shift {
                    true if total.0.abs() > total.1.abs() => (total.0, 0.0),
                    true => (0.0, total.1),
                    false => total,
                };
                self.apply_total("Move", Affine::translate(t.0, t.1));
            }
            Drag::Rotate { center, raw, before } => {
                let angle = |p: (f64, f64)| (p.1 - center.1).atan2(p.0 - center.0).to_degrees();
                let step = (angle(b) - angle(a) + 180.0).rem_euclid(360.0) - 180.0;
                let raw = raw + step * fine;
                self.canvas.drag = Some(Drag::Rotate { center, raw, before });
                // Shift snaps to 15°, otherwise 0.1° steps give clean numbers.
                let grid = if mods.shift { 15.0 } else { 0.1 };
                let target = ((before - raw) / grid).round() * grid;
                self.apply_total("Rotate", Affine::rotate_deg(before - target).around(center));
            }
            Drag::Scale { anchor, corner } => {
                let axis = (corner.0 - anchor.0, corner.1 - anchor.1);
                let len2 = axis.0 * axis.0 + axis.1 * axis.1;
                let current = self.adjust.as_ref().map_or(1.0, |a| a.m.det().abs().sqrt());
                let step = ((b.0 - a.0) * axis.0 + (b.1 - a.1) * axis.1) / len2.max(1e-9);
                let k = (current + step * fine).max(0.02);
                self.apply_total("Resize", Affine::scale(k, k).around(anchor));
            }
        }
    }

    // ---- typing ----------------------------------------------------------

    pub(super) fn edit_selected_text(&mut self) {
        self.edit_text_at(None);
    }

    /// Put a text cursor into the selected text, at a screen position (with the
    /// rectangle of its page) or, without one, at its end.
    fn edit_text_at(&mut self, at: Option<(Pos2, Rect)>) {
        self.finish_adjust();
        let Some(Selected { page, sel: Selection::Text { line, units } }) = self.selected.clone() else {
            return;
        };
        let Some(scene) = self.scene(page) else { return };
        if !scene.is_readable(line) {
            self.error(anyhow::anyhow!(
                "This PDF does not say which letters this text contains, so it cannot be retyped. \
                 You can still move, turn, resize, recolor or delete it."
            ));
            return;
        }
        // Always the whole line, so the cursor can go anywhere in it.
        let all = &scene.lines[line].units;
        let text = scene.text(line, 0..all.len());
        let mut carets = vec![];
        for u in all {
            let n = u.text.chars().count();
            carets.extend((0..n).map(|i| u.x0 + (u.x1 - u.x0) * i as f64 / n as f64));
        }
        carets.push(all[all.len() - 1].x1);
        let count = |r: Range<usize>| scene.text(line, r).chars().count();
        let chosen = (count(0..units.start), count(0..units.end));
        let now = self.ctx.input(|i| i.time);
        let mut editor = TextEditor {
            page,
            line,
            text,
            carets,
            notes: Notes::default(),
            field: egui::Id::unique(("page_text", now.to_bits())),
            // A selected word or letter is replaced by typing.
            set_cursor: Some(if self.granularity == Granularity::Line { (chosen.1, chosen.1) } else { chosen }),
            mouse_anchor: None,
            last_cursor: (0, 0),
            moved_at: now,
            scene,
        };
        if let Some((pos, rect)) = at.filter(|_| self.granularity == Granularity::Line)
            && let Some(p) = to_page(&editor.scene, rect, self.canvas.zoom, pos)
        {
            let i = editor.index_at(p);
            editor.set_cursor = Some((i, i));
        }
        self.selected = Some(Selected { page, sel: Selection::Text { line, units: 0..editor.scene.lines[line].units.len() } });
        self.editor = Some(editor);
    }

    /// Mouse, keyboard and cursor of the text being typed. Returns false if a
    /// click elsewhere has ended it.
    fn type_text(&mut self, ui: &mut Ui, bg: &egui::Response, visible: &[(ObjectId, Rect)]) -> bool {
        use egui::text::{CCursor, CCursorRange};
        let Some(e) = &mut self.editor else { return false };
        let rect = visible.iter().find(|(p, _)| *p == e.page).map(|(_, r)| *r);
        let zoom = self.canvas.zoom;
        let (pointer, pressed, down, shift) = ui.input(|i| {
            (i.pointer.interact_pos(), i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers.shift)
        });
        let on_text = |e: &TextEditor, pos: Pos2| {
            let p = to_page(&e.scene, rect?, zoom, pos)?;
            quad_contains(&e.quad(), p, 3.0 / zoom as f64).then_some(p)
        };
        if bg.contains_pointer() && pointer.is_some_and(|p| on_text(e, p).is_some()) {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
        if pressed && bg.is_pointer_button_down_on() {
            let Some(p) = pointer.and_then(|p| on_text(e, p)) else {
                self.finish_text_editor(true);
                self.selected = None;
                return false;
            };
            let i = e.index_at(p);
            let anchor = if shift { e.last_cursor.0 } else { i };
            e.mouse_anchor = Some(anchor);
            e.set_cursor = Some((anchor, i));
        } else if let (true, Some(anchor), Some(pos)) = (down, e.mouse_anchor, pointer) {
            if let Some(p) = rect.and_then(|r| to_page(&e.scene, r, zoom, pos))
                && ui.input(|i| i.pointer.is_decidedly_dragging())
            {
                e.set_cursor = Some((anchor, e.index_at(p)));
            }
        } else {
            e.mouse_anchor = None;
        }
        if bg.triple_clicked() {
            e.set_cursor = Some((0, e.text.chars().count()));
        } else if bg.double_clicked()
            && let Some(p) = pointer.and_then(|p| on_text(e, p))
        {
            e.set_cursor = Some(e.word_at(e.index_at(p)));
        }

        // Enter and Escape end typing, so the field must not see them.
        let (enter, escape) = ui.input_mut(|i| {
            (i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape))
        });
        if enter || escape {
            self.finish_text_editor(enter);
            return true;
        }

        let screen = |e: &TextEditor, x: f64, y: f64| {
            let l = &e.scene.lines[e.line];
            let (x, y) = e.scene.page_box.to_view().apply(l.frame.apply((x, y * l.size)));
            rect.map(|r| r.min + vec2(x as f32, y as f32) * zoom)
        };

        // The field is a single invisible point at the cursor.
        // Without focus it would forget the selection, so repeat that then.
        let focused = ui.memory(|m| m.has_focus(e.field));
        if self.confirm.is_none() {
            ui.memory_mut(|m| m.request_focus(e.field));
        }
        if let Some((anchor, head)) = if focused { e.set_cursor.take() } else { e.set_cursor } {
            let mut state = egui::text_edit::TextEditState::load(ui.ctx(), e.field).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(anchor), CCursor::new(head))));
            state.store(ui.ctx(), e.field);
        }
        let head = e.last_cursor.1.min(e.carets.len() - 1);
        let home = screen(e, e.carets[head], 0.0).unwrap_or(ui.clip_rect().center());
        let place = egui::UiBuilder::new().max_rect(Rect::from_min_size(home, Vec2::splat(1.0)));
        let before = e.text.clone();
        let out = ui
            .scope_builder(place, |ui| {
                let v = ui.visuals_mut();
                v.text_cursor.stroke = Stroke::NONE;
                v.selection.bg_fill = Color32::TRANSPARENT;
                v.selection.stroke = Stroke::NONE;
                egui::TextEdit::singleline(&mut e.text)
                    .id(e.field)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .font(FontId::proportional(1.0))
                    .text_color(Color32::TRANSPARENT)
                    .desired_width(1.0)
                    .show(ui)
            })
            .inner;
        if !focused {
            ui.ctx().request_repaint();
        }

        let mut failed = None;
        if e.text != before
            && let Some(open) = &mut self.open
        {
            // The page was already drawn in this frame.
            ui.ctx().request_repaint();
            open.pdf.rollback();
            let units = 0..e.scene.lines[e.line].units.len();
            match edit::replace_text(&mut open.pdf, &e.scene, e.line, &units, &e.text) {
                Ok(new) => {
                    e.carets = new.carets;
                    let own = &e.scene.fonts[e.scene.run_of(e.line, &units).font].name;
                    let hint = if new.notes == e.notes {
                        None
                    } else if !new.notes.missing.is_empty() {
                        let list: String = new.notes.missing.iter().collect();
                        Some(format!("No font on this computer has: {list}"))
                    } else {
                        // The very same font from this computer is no news.
                        let other = new.notes.substitute.as_ref().filter(|f| *f != own);
                        other.map(|f| format!("The PDF's font lacks some of these letters, using {f} for them"))
                    };
                    e.notes = new.notes;
                    if let Some(h) = hint {
                        self.notify(h);
                    }
                }
                Err(err) => failed = Some(err),
            }
        }
        if let Some(err) = failed {
            self.finish_text_editor(false);
            self.error(err);
            return true;
        }

        // Selection and cursor, drawn where the letters are.
        let Some(e) = &mut self.editor else { return true };
        let last = e.carets.len() - 1;
        let cursor = match out.state.cursor.char_range() {
            Some(r) => (r.secondary.index.0.min(last), r.primary.index.0.min(last)),
            None => (last, last),
        };
        let now = ui.input(|i| i.time);
        if cursor != e.last_cursor || e.text != before {
            (e.last_cursor, e.moved_at) = (cursor, now);
        }
        let l = &e.scene.lines[e.line];
        let (low, high) = (l.descent, l.ascent);
        let corner = |i: usize, y: f64| screen(e, e.carets[i], y);
        if cursor.0 != cursor.1 {
            let points = [(cursor.0, low), (cursor.1, low), (cursor.1, high), (cursor.0, high)];
            let points: Vec<Pos2> = points.into_iter().filter_map(|(i, y)| corner(i, y)).collect();
            ui.painter().add(Shape::convex_polygon(points, ACCENT.gamma_multiply(0.3), Stroke::NONE));
        }
        let from = [e.carets[0], e.carets[last]].map(|x| screen(e, x, low - 0.06));
        if let [Some(a), Some(b)] = from {
            ui.painter().line_segment([a, b], Stroke::new(1.0, ACCENT.gamma_multiply(0.6)));
        }
        const BLINK: f64 = 0.53;
        let phase = (now - e.moved_at) / BLINK;
        if phase as u64 % 2 == 0
            && let (Some(a), Some(b)) = (corner(cursor.1, low), corner(cursor.1, high))
        {
            ui.painter().line_segment([a, b], Stroke::new(2.0, ACCENT));
        }
        ui.ctx().request_repaint_after_secs(((1.0 - phase.fract()) * BLINK) as f32 + 0.01);
        true
    }

    /// Close the text editor, keeping or discarding what was typed.
    pub(super) fn finish_text_editor(&mut self, keep: bool) {
        let Some(e) = self.editor.take() else { return };
        let Some(open) = &mut self.open else { return };
        if !keep {
            open.pdf.rollback();
            return;
        }
        if !open.pdf.commit("Edit text") {
            return;
        }
        // Select the line again. It may have been taken apart or deleted.
        self.selected = None;
        if e.text.trim().is_empty() {
            return;
        }
        let old = Selection::Text { line: e.line, units: 0..1 };
        let l = &e.scene.lines[e.line];
        let (x0, x1) = (e.carets[0], e.carets[e.carets.len() - 1]);
        let quad = crate::geom::quad_of(&l.frame, x0, l.descent * l.size, x1, l.ascent * l.size);
        let page = e.page;
        self.selected = self.scene(page).and_then(|s| s.find_near(&old, &quad)).map(|sel| Selected { page, sel });
    }
}

/// Screen position → page space, for a page drawn at `rect`.
fn to_page(scene: &Scene, rect: Rect, zoom: f32, pos: Pos2) -> Option<(f64, f64)> {
    let v = (pos - rect.min) / zoom;
    Some(scene.page_box.to_view().invert()?.apply((v.x as f64, v.y as f64)))
}

/// Selection outline with its grips, in screen coordinates.
struct Handles {
    corners: [Pos2; 4],
    top: Pos2,
    knob: Pos2,
    quad: Quad,
}

impl Handles {
    fn new(quad: &Quad, m: &Affine) -> Self {
        let corners = quad.map(|p| {
            let (x, y) = m.apply(p);
            Pos2::new(x as f32, y as f32)
        });
        let top = corners[2] + (corners[3] - corners[2]) / 2.0;
        let bottom = corners[0] + (corners[1] - corners[0]) / 2.0;
        let up = (top - bottom).normalized();
        let up = if up.length() > 0.5 { up } else { vec2(0.0, -1.0) };
        Self { corners, top, knob: top + up * KNOB_DISTANCE, quad: *quad }
    }

    fn grab(&self, p: Pos2, m: &Affine) -> Option<Drag> {
        let reach = KNOB + 4.0;
        if p.distance(self.knob) < reach + 2.0 {
            return Some(Drag::Rotate { center: quad_center(&self.quad), raw: 0.0, before: 0.0 });
        }
        for i in 0..4 {
            if p.distance(self.corners[i]) < reach {
                return Some(Drag::Scale { anchor: self.quad[(i + 2) % 4], corner: self.quad[i] });
            }
        }
        let at = m.invert()?.apply((p.x as f64, p.y as f64));
        quad_contains(&self.quad, at, 0.0).then_some(Drag::Move { total: (0.0, 0.0) })
    }

    fn paint(&self, ui: &Ui) {
        let line = Stroke::new(1.5, ACCENT);
        let p = ui.painter();
        p.add(Shape::closed_line(self.corners.to_vec(), line));
        p.line_segment([self.top, self.knob], line);
        p.circle(self.knob, KNOB, Color32::WHITE, line);
        for c in self.corners {
            p.rect(
                Rect::from_center_size(c, Vec2::splat(8.0)),
                1,
                Color32::WHITE,
                line,
                egui::StrokeKind::Middle,
            );
        }
    }
}
