//! The page view: scrolling, selecting, dragging handles and typing.

use super::clipboard::{COPY, paste_button};
use super::adjust::{Placement, around, normalize_angle};
use super::align::{self, Aligned, Edges};
use super::area::Area;
use super::reading::MarkedText;
use super::sidebar::rotate_entries;
use super::text_box::{self, Grip, Side};
use super::{ACCENT, App, Selected, new_pages_hint, theme};
use crate::edit::{self, Cut, Format, NewText, Notes, TracedLine};
use crate::flow::{self, BREAK, COLUMN, Flow, OUTER, SINGLE, Segment};
use crate::geom::{Affine, Point, Quad, quad_center, quad_contains, quad_of};
use crate::room::Room;
use crate::scene::{Granularity, Line, Rgb, Scene, Selection};
use crate::shape::{Kind, stretch};
use eframe::egui::text::{CCursor, CCursorRange};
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
    /// How far down on that page, in points.
    pub(super) go_down: f32,
    /// The page the view went to, and how far it was scrolled then. It is the
    /// page in view until the user moves, even if it is too close to the end of
    /// the file to get to the top.
    arrived: Option<(ObjectId, Vec2)>,
    pub near_thumbs: HashSet<ObjectId>,
    zoom_request: f32,
    center_request: bool,
    /// How far the view is scrolled: sideways from the middle of the pages, and
    /// down from the top.
    offset: Vec2,
    scroll_id: Option<egui::Id>,
    /// How much wider the content is than the view, see [`Layout::overhang`].
    /// None until a new file has been placed.
    overhang: Option<f32>,
    drag: Option<Drag>,
    /// Pointer position up to which the drag has been applied.
    drag_from: Pos2,
    /// What the text that is being moved lines up with.
    pub(super) aligned: Option<Aligned>,
    /// Everything in there is being selected.
    pub(super) marked: Option<Area>,
    /// The same for text, while reading.
    pub(super) marked_text: Option<MarkedText>,
    /// Visible pages and where they are on screen.
    visible: Vec<PlacedPage>,
    /// The same for all pages.
    pub(super) places: Vec<PlacedPage>,
    /// The part of the window the pages are shown in.
    area: Rect,
    /// The menu of a right-click where there is no text, while it is open.
    pub(super) menu: Option<PageMenu>,
}

#[derive(Clone, Copy)]
pub(super) struct PageMenu {
    /// Where it was opened: on the screen, and the page there.
    pub at: (Pos2, PlacedPage),
    pub can_paste: bool,
    /// It is about a picture or shape, which is selected.
    pub can_copy: bool,
}

impl Default for CanvasState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            fit: true,
            fit_page: 0,
            current: 0,
            go_to: None,
            go_down: 0.0,
            arrived: None,
            near_thumbs: HashSet::new(),
            zoom_request: 1.0,
            center_request: false,
            offset: Vec2::ZERO,
            scroll_id: None,
            overhang: None,
            drag: None,
            drag_from: Pos2::ZERO,
            aligned: None,
            marked: None,
            marked_text: None,
            visible: vec![],
            places: vec![],
            area: Rect::ZERO,
            menu: None,
        }
    }
}

/// Ranges of units in some lines of a page.
pub(super) type Letters = Vec<(usize, Range<usize>)>;

/// A page and where it is on the screen.
#[derive(Clone, Copy)]
pub struct PlacedPage {
    pub id: ObjectId,
    pub rect: Rect,
}

/// Where all pages are on the screen.
struct View {
    /// Screen points per PDF point.
    zoom: f32,
    pages: Vec<PlacedPage>,
}

impl View {
    fn rect_of(&self, page: ObjectId) -> Option<Rect> {
        rect_of(&self.pages, page)
    }
}

fn rect_of(pages: &[PlacedPage], page: ObjectId) -> Option<Rect> {
    pages.iter().find(|p| p.id == page).map(|p| p.rect)
}

pub(super) fn page_under(pages: &[PlacedPage], pos: Pos2) -> Option<PlacedPage> {
    pages.iter().find(|p| p.rect.contains(pos)).copied()
}

impl CanvasState {
    pub fn zoom_by(&mut self, factor: f32) {
        self.zoom_request *= factor;
    }

    /// Fit the page in view and bring it back to the middle, even if the zoom
    /// is already right and it was only moved sideways.
    pub fn fit_width(&mut self) {
        self.fit = true;
        self.fit_page = self.current;
        self.center_request = true;
    }

    /// Let go of what is being dragged.
    pub(super) fn end_drag(&mut self) {
        self.drag = None;
        self.aligned = None;
        self.marked = None;
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Move { total: Point },
    /// `raw`: angle in page space, before snapping.
    Rotate { center: Point, raw: f64, before: f64 },
    Scale { anchor: Point, corner: Point },
    /// Pull at the sides of a shape as it was at the start: -1 is left or down,
    /// 1 is right or up, 0 stays.
    Stretch { quad: Quad, sides: (i8, i8), total: Point },
    /// Pull at the side of a text box. The text editor does that, see [`Pulled`].
    Width(Side),
}

/// Shapes are smaller than this only by accident (points).
const SMALLEST: f64 = 1.0;

/// The cursor in the edited text, in characters. What is between its ends is
/// marked.
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) struct Cursor {
    /// The end that stays where it is while marking.
    anchor: usize,
    /// The end that moves.
    head: usize,
}

impl Cursor {
    fn at(i: usize) -> Self {
        Cursor { anchor: i, head: i }
    }

    fn marks(self) -> bool {
        self.anchor != self.head
    }

    fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    /// Not behind the last place in a text that may have become shorter.
    fn up_to(self, last: usize) -> Self {
        Cursor { anchor: self.anchor.min(last), head: self.head.min(last) }
    }
}

/// Ways of the cursor that depend on how the lines are broken.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    Up,
    Down,
    LineStart,
    LineEnd,
}

/// Where the mouse was used while typing.
#[derive(Clone, Copy, PartialEq)]
enum MouseUse {
    /// In the text, or not at all.
    Text,
    /// A click anywhere else, which ends typing.
    Elsewhere,
    /// The side of a box was released that was only selected before.
    Released,
}

/// A grip of the text box that is being pulled.
#[derive(Clone, Copy)]
struct Pull {
    grip: Grip,
    pulled: Pulled,
    /// The text was only selected before, so typing ends with this.
    ends_typing: bool,
}

/// How everything was when a grip was grabbed.
#[derive(Clone, Copy)]
enum Pulled {
    Side {
        side: Side,
        /// Where it was grabbed, along the baseline.
        from: f64,
        sides: (f64, f64),
    },
    Corner {
        /// Where it was grabbed, in page space.
        from: Point,
        /// The opposite corner of the letters, which stays.
        anchor: Point,
        doubling: Point,
        transform: Affine,
        sides: (f64, f64),
        /// The sides if they were chosen before, also by the last pull.
        chosen: Option<(f64, f64)>,
        /// End of the longest line.
        widest: f64,
    },
}

/// What happens to the typed text when typing ends.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Ending {
    Keep,
    Discard,
}

/// The invisible text field after it was shown.
struct Field {
    output: egui::text_edit::TextEditOutput,
    /// The text before the field got the events of this frame.
    before: String,
    /// The cursor it was told to have.
    wanted: Option<Cursor>,
}

/// What is on the page only because it is being typed in.
pub(super) enum Added {
    /// Text that did not exist before.
    New(NewText),
    /// A line of a scan that became text, and its place in the list of those lines.
    Traced(usize, TracedLine),
}

/// Typing directly on the page. An invisible text field does the actual text
/// editing (keyboard, clipboard, accents); the page shows the result.
pub struct TextEditor {
    page: ObjectId,
    /// The page before typing began; every keystroke is applied to this.
    scene: Rc<Scene>,
    /// The first (or only) line.
    line: usize,
    /// The edited text, and which part of it belongs to which line of the PDF.
    text: String,
    segments: Vec<Segment>,
    /// The edited lines, and where the text continues when they are full.
    flow: Flow,
    /// Text that is being added, and the page without it.
    added: Option<(Rc<Scene>, Added)>,
    /// Something was typed.
    touched: bool,
    /// The cursor got where it is by typing, and was not put there.
    is_typing: bool,
    /// Opened again after the text was marked, see `type_again`.
    is_reopened: bool,
    /// Color, size and so on, and what of that is on the page already.
    pub(super) format: Format,
    shown_format: Format,
    /// Position in front of each character: along the baseline of the first
    /// line, and how far above it. Text on the following pages goes on below
    /// the end of this one, see `cuts`.
    carets: Vec<Point>,
    /// How far the cursor leans to the right at each of them. Italic letters reach
    /// beyond their width at the top, and a straight one would cover them.
    slants: Vec<f64>,
    cuts: Vec<Cut>,
    /// What has to make way for new lines.
    room: Option<Room>,
    /// Whether that was wanted when the page was written last.
    made_room: bool,
    new_pages: usize,
    /// Where the cursor would like to be while it goes up or down through
    /// lines of different length.
    goal: Option<f64>,
    notes: Notes,
    field: egui::Id,
    /// Cursor movement by mouse: fixed end and moving end.
    set_cursor: Option<Cursor>,
    mouse_anchor: Option<usize>,
    pull: Option<Pull>,
    /// What the pulled side can line up with, once that is known.
    edges: Option<Edges>,
    /// Where it does, as displayed.
    lined_up: Option<f64>,
    /// Restarts the blinking whenever the cursor moves.
    last_cursor: Cursor,
    moved_at: f64,
    /// The cursor has moved and should be brought into view.
    follow: bool,
    /// A new line was chosen in the menu.
    add_line: bool,
    /// What the menu offers, as of when it was opened.
    menu: TextMenu,
}

#[derive(Default)]
struct TextMenu {
    /// Label and text of what can be copied, and which part of the text it is.
    copy: Option<(&'static str, String, Range<usize>)>,
    can_paste: bool,
    /// Where it was opened.
    at: Option<(Pos2, PlacedPage)>,
}

impl TextEditor {
    /// Take over what was typed for the lines of the PDF and the colors.
    fn follow_change(&mut self, before: &str) {
        let (gone, added) = flow::difference(before, &self.text);
        self.format.color.follow(&gone, added.len());
        self.format.font.follow(&gone, added.len());
        if self.flow.whole {
            flow::change(&mut self.segments, &self.text);
        }
        self.touched = true;
    }

    /// Whether the text did not exist before.
    fn is_new(&self) -> bool {
        matches!(self.added, Some((_, Added::New(_))))
    }

    /// The coordinates of the carets on the page.
    fn frame(&self) -> Affine {
        self.scene.lines[self.line].frame.then(&self.format.transform)
    }

    /// How far text moves that is lifted up on one of the following pages.
    fn lifted(&self, lift: f64) -> Affine {
        let (dx, dy) = self.scene.lines[self.line].frame.apply_vec((0.0, lift));
        Affine::translate(dx, dy)
    }

    /// The marked characters, if any.
    pub(super) fn marked(&self) -> Option<Range<usize>> {
        let cursor = self.set_cursor.unwrap_or(self.last_cursor);
        cursor.marks().then(|| cursor.range())
    }

    /// What color and font are chosen for: only the marked text, or everything
    /// (`None`) if there is none.
    fn marked_part(&self) -> Option<Range<usize>> {
        self.marked().filter(|m| m.len() < self.text.chars().count())
    }

    pub(super) fn set_color(&mut self, color: Rgb) {
        self.format.color.set(self.marked_part(), color);
    }

    pub(super) fn set_font(&mut self, family: String) {
        self.format.font.set(self.marked_part(), family);
    }

    /// Mark what is selected, if that is only a part of the text.
    pub(super) fn mark_selected(&mut self, sel: &Selection) -> Option<Range<usize>> {
        let Selection::Text { line, units } = sel else { return None };
        let count = |r: Range<usize>| self.scene.text(*line, r).chars().count();
        let cursor = Cursor { anchor: count(0..units.start), head: count(0..units.end) };
        self.set_cursor = Some(cursor.up_to(self.segments[0].text.chars().count()));
        self.marked_part()
    }

    /// Outline of some characters that are on one line.
    pub(super) fn quad_of(&self, part: &Range<usize>) -> Option<Quad> {
        let ((x0, y), (x1, end)) = (*self.carets.get(part.start)?, *self.carets.get(part.end)?);
        let l = &self.scene.lines[self.line];
        let quad = crate::geom::quad_of(&self.frame(), x0, y + l.descent * l.size, x1, y + l.ascent * l.size);
        ((y - end).abs() < 1e-3 && self.sheet_of(y).0 == self.page).then_some(quad)
    }

    /// The page, and the outlines of the marked letters, or else of all, one for each line.
    pub(super) fn marked_quads(&self) -> (ObjectId, Vec<Quad>) {
        let marked = self.marked().unwrap_or(0..self.carets.len());
        let part = |r: Range<usize>| r.start.max(marked.start)..(r.end - 1).min(marked.end);
        let parts = self.rows().into_iter().map(part).filter(|p| p.start < p.end);
        (self.page, parts.filter_map(|p| self.quad_of(&p)).collect())
    }

    /// The line that shows how high the text is. A bullet in front can have
    /// another font and size.
    fn text_line(&self) -> &Line {
        let lines = if self.flow.whole { &self.flow.lines[..] } else { &[self.line] };
        let parts: Vec<_> = lines.iter().map(|l| (*l, 0..self.scene.lines[*l].units.len())).collect();
        &self.scene.lines[flow::sample(&self.scene, &parts).map_or(self.line, |(line, _)| line)]
    }

    /// A point in the letter whose color and font the panel shows.
    fn sample(&self) -> (usize, ObjectId, Point) {
        let i = self.marked().map_or_else(|| flow::chars_before_text(&self.text), |m| m.start).min(self.carets.len() - 1);
        let ((x, y), size) = (self.carets[i], self.text_line().size);
        let next = self.carets.get(i + 1).filter(|c| (c.1 - y).abs() < 1e-3).map_or(x, |c| c.0);
        let (page, lift) = self.sheet_of(y);
        (i, page, self.lifted(lift).apply(self.frame().apply(((x + next) / 2.0, y + 0.3 * size))))
    }

    pub(super) fn line_spacing(&self) -> Option<f64> {
        let size = self.text_line().size;
        let starts: Vec<f64> = self.rows().iter().map(|r| self.carets[r.start].1).collect();
        let gaps = starts.windows(2).map(|w| w[0] - w[1]).filter(|g| *g > 0.1 * size);
        gaps.reduce(f64::min).map(|g| g / (SINGLE * size))
    }

    pub(super) fn placement(&self) -> Placement {
        let (l, m) = (self.text_line(), &self.format.transform);
        let quads = self.quads(l);
        let quad = if quads.is_empty() {
            let (x, y) = self.carets[0];
            crate::geom::quad_of(&self.frame(), x, y + l.descent * l.size, x, y + l.ascent * l.size)
        } else {
            around(&self.frame(), &quads)
        };
        let k = m.det().abs().sqrt();
        let turn = self.scene.angle(&Selection::Text { line: self.line, units: 0..1 }) + normalize_angle(m.angle_deg());
        Placement {
            quad,
            center: quad_center(&quad),
            angle: normalize_angle(-turn),
            size: l.size * k,
            height: (quad[1].0 - quad[2].0).hypot(quad[1].1 - quad[2].1),
        }
    }

    /// Ranges of carets that are on the same line.
    fn rows(&self) -> Vec<Range<usize>> {
        let mut out: Vec<Range<usize>> = vec![];
        for (i, c) in self.carets.iter().enumerate() {
            match out.last_mut() {
                Some(r) if (self.carets[r.start].1 - c.1).abs() < 1e-3 => r.end = i + 1,
                _ => out.push(i..i + 1),
            }
        }
        out
    }

    /// The page that text at this height is on, and how far it moves up there.
    fn sheet_of(&self, y: f64) -> (ObjectId, f64) {
        self.cuts.iter().rfind(|c| y <= c.height).map_or((self.page, 0.0), |c| (c.page, c.lift))
    }

    /// The edited text as it is now, one outline for each line that is still on
    /// the first page. They are as high as the letters of a line `l`.
    fn quads(&self, l: &Line) -> Vec<Quad> {
        let quad = |r: Range<usize>| {
            let ((x0, y), (x1, _)) = (self.carets[r.start], self.carets[r.end - 1]);
            crate::geom::quad_of(&self.frame(), x0, y + l.descent * l.size, x1.max(x0), y + l.ascent * l.size)
        };
        // Empty lines have no letters that could be found on the page.
        let here = |r: &Range<usize>| r.len() > 1 && self.sheet_of(self.carets[r.start].1).0 == self.page;
        self.rows().into_iter().filter(here).map(quad).collect()
    }

    /// The text box, one for each page the text is on. It gets wider with the text
    /// until a line is full.
    fn outlines(&self, zoom: f32) -> Vec<(ObjectId, Quad)> {
        self.outlines_between(self.box_sides(), zoom)
    }

    /// From one side to the other, or as wide as the text, and as high as that.
    fn outlines_between(&self, (left, right): (f64, f64), zoom: f32) -> Vec<(ObjectId, Quad)> {
        let l = self.text_line();
        let (mut x0, mut x1) = (left, right);
        let mut heights: Vec<(ObjectId, f64, f64, f64)> = vec![];
        for (x, y) in &self.carets {
            (x0, x1) = (x0.min(*x), x1.max(*x));
            let (page, lift) = self.sheet_of(*y);
            match heights.iter_mut().find(|(p, ..)| *p == page) {
                Some((_, _, y0, y1)) => (*y0, *y1) = (y0.min(*y), y1.max(*y)),
                None => heights.push((page, lift, *y, *y)),
            }
        }
        let (beside, above) = text_box::pad(l.size, zoom * self.format.transform.det().abs().sqrt() as f32);
        let outline = |(page, lift, y0, y1)| {
            let (low, high) = (y0 + l.descent * l.size - above, y1 + l.ascent * l.size + above);
            let frame = self.frame().then(&self.lifted(lift));
            (page, crate::geom::quad_of(&frame, x0 - beside, low, x1 + beside, high))
        };
        heights.into_iter().map(outline).collect()
    }

    /// Between these, lines are broken: left and right along the baseline.
    fn sides(&self) -> (f64, f64) {
        self.format.sides.unwrap_or(self.flow.sides())
    }

    /// Left and right side of the box that is shown. As long as no line is full and
    /// nobody chose a width, it ends right behind the text.
    fn box_sides(&self) -> (f64, f64) {
        let (sides, size) = (self.sides(), self.text_line().size);
        let is_chosen = self.format.sides.is_some() && !self.format.has_guessed_sides;
        let has_width = is_chosen || self.scene.box_width(self.line).is_some();
        // The rows of a table end behind their last column, also when a cell has more lines.
        let is_row = !self.flow.columns_of(0).is_empty();
        if has_width || !is_row && flow::is_wrapped(&self.text, &self.carets, size) {
            return sides;
        }
        let end = self.carets.iter().map(|c| c.0).fold(sides.0, f64::max);
        (sides.0, text_box::right_behind(end, sides, size))
    }

    /// The box on the first page on the screen, if its sides can be pulled. They
    /// cannot if only one line of a paragraph is edited.
    fn box_on_screen(&self, view: &View) -> Option<[Pos2; 4]> {
        if !self.flow.whole && self.flow.lines.len() > 1 {
            return None;
        }
        let (_, outline) = self.outlines(view.zoom).into_iter().find(|(page, _)| *page == self.page)?;
        let (rect, to_view) = (view.rect_of(self.page)?, self.scene.page_box.to_view());
        Some(outline.map(|p| view_to_screen(rect, view.zoom, to_view.apply(p))))
    }

    /// Where a screen position is along the baseline.
    fn along(&self, view: &View, pos: Pos2) -> Option<f64> {
        let p = to_page(&self.scene, view.rect_of(self.page)?, view.zoom, pos)?;
        Some(self.frame().invert()?.apply(p).0)
    }

    fn start_pull(&mut self, grip: Grip, view: &View, pos: Pos2, ends_typing: bool) {
        (self.edges, self.lined_up) = (None, None);
        let pulled = match grip {
            Grip::Side(side) => self.along(view, pos).map(|from| Pulled::Side { side, from, sides: self.box_sides() }),
            Grip::Corner(corner) => self.grab_corner(corner, view, pos),
        };
        self.pull = pulled.map(|pulled| Pull { grip, pulled, ends_typing });
    }

    fn grab_corner(&self, corner: usize, view: &View, pos: Pos2) -> Option<Pulled> {
        let from = to_page(&self.scene, view.rect_of(self.page)?, view.zoom, pos)?;
        let (_, outline) = self.outlines(view.zoom).into_iter().find(|(page, _)| *page == self.page)?;
        let (frame, transform, sides) = (self.frame(), self.format.transform, self.sides());
        let inverse = frame.invert()?;
        let scale = transform.det().abs().sqrt();
        let (_, above) = text_box::pad(self.text_line().size, view.zoom * scale as f32);
        let (low, high) = (inverse.apply(outline[0]).1 + above, inverse.apply(outline[2]).1 - above);
        let widest = self.carets.iter().map(|c| c.0).fold(sides.0 + 2.0 * self.text_line().size, f64::max);
        let letters = quad_of(&frame, sides.0, low, widest, high);
        Some(Pulled::Corner {
            from,
            anchor: letters[(corner + 2) % 4],
            doubling: text_box::doubling(&letters, corner, view.zoom as f64),
            transform,
            sides,
            chosen: self.format.sides,
            widest,
        })
    }

    /// With `is_free`, a side goes exactly where the mouse is.
    fn pull_to(&mut self, pull: Pull, view: &View, pos: Pos2, is_free: bool) {
        match pull.pulled {
            Pulled::Side { side, from, sides } => self.pull_side_to(side, from, sides, view, pos, is_free),
            Pulled::Corner { from, anchor, doubling, transform, sides, chosen, widest } => {
                let rect = view.rect_of(self.page);
                let Some(p) = rect.and_then(|r| to_page(&self.scene, r, view.zoom, pos)) else { return };
                if p == from && transform == self.format.transform {
                    return;
                }
                let k = text_box::factor((p.0 - from.0, p.1 - from.1), doubling).max(0.02);
                let before = self.scene.lines[self.line].frame.then(&transform);
                self.format.transform = transform.then(&Affine::scale(k, k).around(anchor));
                self.format.sides = chosen;
                if chosen.is_none() && self.scene.box_width(self.line).is_none() {
                    let right = text_box::right_after(sides.1, widest, &before, &self.frame());
                    self.format.sides = (right < sides.1 - 0.01).then_some((sides.0, right));
                    self.format.has_guessed_sides = self.format.sides.is_some();
                }
            }
        }
    }

    fn pull_side_to(&mut self, side: Side, from: f64, sides: (f64, f64), view: &View, pos: Pos2, is_free: bool) {
        let Some(x) = self.along(view, pos) else { return };
        let mut by = x - from;
        if by == 0.0 && self.format.sides.is_none() {
            return;
        }
        let at = if side == Side::Left { sides.0 } else { sides.1 };
        // Only text that is upright as displayed lines up.
        let to_view = self.frame().then(&self.scene.page_box.to_view());
        let is_upright = to_view.a > 0.0 && to_view.b.abs() < 1e-3 * to_view.a;
        let edges = self.edges.as_ref().filter(|_| is_upright && !is_free);
        self.lined_up = edges.and_then(|e| e.closest(side, to_view.apply((at + by, 0.0)).0, view.zoom));
        if let Some(x) = self.lined_up {
            by = (x - to_view.e) / to_view.a - at;
        }
        let (first, last) = Flow::sides_on_page(&self.scene, &self.frame());
        let least = text_box::LEAST_WIDTH * self.text_line().size;
        let (left, right) = sides;
        self.format.has_guessed_sides = false;
        self.format.sides = Some(match side {
            Side::Left => ((left + by).max(first).min(right - least), right),
            Side::Right => (left, (right + by).min(last).max(left + least)),
        });
    }

    /// The text as it was before typing.
    fn old_text(&self) -> String {
        self.text_of(&self.flow.segments(&self.scene))
    }

    fn text_of(&self, segments: &[Segment]) -> String {
        if self.flow.whole { flow::joined(segments) } else { segments[0].text.clone() }
    }

    /// Where the cursor goes with the keys that depend on how the lines are
    /// broken. The text field knows nothing about that.
    fn cursor_after(&mut self, way: Way) -> usize {
        let (rows, head) = (self.rows(), self.last_cursor.head);
        let at = rows.iter().position(|r| r.contains(&head)).unwrap_or(0);
        let x = self.goal.unwrap_or(self.carets[head.min(self.carets.len() - 1)].0);
        let row = match way {
            Way::LineStart => return rows[at].start,
            Way::LineEnd => return rows[at].end - 1,
            Way::Up if at == 0 => return 0,
            Way::Up => &rows[at - 1],
            Way::Down => match rows.get(at + 1) {
                Some(r) => r,
                None => return self.carets.len() - 1,
            },
        };
        self.goal = Some(x);
        let near = |i: &usize| (self.carets[*i].0 - x).abs();
        row.clone().min_by(|a, b| near(a).total_cmp(&near(b))).unwrap_or(head)
    }

    /// Character boundary closest to a point on one of the pages.
    fn index_at(&self, page: ObjectId, p: Point) -> usize {
        let l = self.text_line();
        // All rows on a page are lifted by the same distance.
        let lift = self.cuts.iter().find(|c| c.page == page && page != self.page).map_or(0.0, |c| c.lift);
        let Some(m) = self.frame().then(&self.lifted(lift)).invert() else { return 0 };
        let (x, y) = m.apply(p);
        let middle = (l.ascent + l.descent) / 2.0 * l.size;
        let away = |r: &Range<usize>| {
            let y0 = self.carets[r.start].1;
            if self.sheet_of(y0).0 == page { (y0 + middle - y).abs() } else { f64::MAX }
        };
        let row = self.rows().into_iter().min_by(|a, b| away(a).total_cmp(&away(b))).unwrap_or(0..1);
        let near = |i: &usize| (self.carets[*i].0 - x).abs();
        row.min_by(|a, b| near(a).total_cmp(&near(b))).unwrap_or(0)
    }

    /// Put the cursor at a screen position on the first page, which is at `rect`.
    fn put_cursor(&mut self, rect: Rect, zoom: f32, pos: Pos2) {
        if let Some(p) = to_page(&self.scene, rect, zoom, pos) {
            self.set_cursor = Some(Cursor::at(self.index_at(self.page, p)));
        }
    }

    /// A part of the text for the clipboard.
    fn plain(&self, part: Range<usize>) -> String {
        let edited = if self.flow.whole { &self.segments[..] } else { &self.segments[..1] };
        self.flow.plain(edited, part)
    }

    /// What a right-click offers to copy: the marked text or else what a click
    /// would select.
    fn to_copy(&self, granularity: Granularity) -> Option<(&'static str, String, Range<usize>)> {
        let cursor = self.set_cursor.unwrap_or(self.last_cursor);
        let (label, part) = match granularity {
            _ if cursor.marks() => ("Copy", cursor.range()),
            Granularity::Paragraph | Granularity::Line => {
                (if self.flow.whole { "Copy paragraph" } else { "Copy line" }, 0..usize::MAX)
            }
            Granularity::Word | Granularity::Letter => {
                let i = cursor.head;
                let is_space = self.text.chars().nth(i).is_none_or(char::is_whitespace);
                ("Copy word", self.word_at(if is_space { i.saturating_sub(1) } else { i }).range())
            }
        };
        let text = self.plain(part.clone());
        (!text.trim().is_empty()).then_some((label, text, part))
    }

    /// A point in each letter of a part of the text, and the page they are on.
    /// Nothing if that is more than one.
    fn points_in(&self, part: &Range<usize>) -> Option<(ObjectId, Vec<Point>)> {
        let size = self.text_line().size;
        let point = |i: usize| {
            let ((x, y), next) = (self.carets[i], self.carets[i + 1]);
            let x = if (next.1 - y).abs() < 1e-3 { (x + next.0) / 2.0 } else { x + 0.1 * size };
            let (page, lift) = self.sheet_of(y);
            (page, self.lifted(lift).apply(self.frame().apply((x, y + 0.3 * size))))
        };
        let (pages, points): (Vec<_>, Vec<_>) = (part.start..part.end.min(self.carets.len() - 1)).map(point).unzip();
        let page = *pages.first()?;
        pages.iter().all(|p| *p == page).then_some((page, points))
    }

    /// The word at a point on one of the pages. Between two words it is the
    /// closer one.
    fn word_under(&self, page: ObjectId, p: Point) -> Cursor {
        let i = self.index_at(page, p);
        let x = self.frame().invert().map_or(0.0, |m| m.apply(p).0);
        // The closest boundary may be the one behind the letter.
        let is_behind = i > 0 && self.carets[i].0 > x && (self.carets[i - 1].1 - self.carets[i].1).abs() < 1e-3;
        let hit = if is_behind { i - 1 } else { i };
        let is_letter = |i: &usize| self.text.chars().nth(*i).is_some_and(|c| !c.is_whitespace());
        self.word_at([hit, i, i.saturating_sub(1)].into_iter().find(is_letter).unwrap_or(hit))
    }

    /// The word (or gap) around a character boundary, marked.
    fn word_at(&self, i: usize) -> Cursor {
        let chars: Vec<char> = self.text.chars().collect();
        let Some(c) = chars.get(i).or(chars.last()) else { return Cursor::default() };
        let same = |d: &char| d.is_alphanumeric() == c.is_alphanumeric() && d.is_whitespace() == c.is_whitespace();
        let i = i.min(chars.len() - 1);
        let anchor = chars[..i].iter().rposition(|d| !same(d)).map_or(0, |k| k + 1);
        let head = chars[i..].iter().position(|d| !same(d)).map_or(chars.len(), |k| i + k);
        Cursor { anchor, head }
    }

    /// The point of the text that is at a screen position. That can also be where the
    /// text could go on.
    fn hit(&self, visible: &[PlacedPage], zoom: f32, pos: Pos2) -> Option<(ObjectId, Point)> {
        self.outlines_between(self.sides(), zoom).into_iter().find_map(|(page, outline)| {
            let place = visible.iter().find(|p| p.id == page)?;
            let p = to_page(&self.scene, place.rect, zoom, pos)?;
            quad_contains(&outline, p, 0.0).then_some((page, p))
        })
    }

    /// Put the cursor where the mouse points and mark what it is dragged over.
    fn follow_mouse(&mut self, ui: &Ui, bg: &egui::Response, visible: &[PlacedPage], view: &View) -> MouseUse {
        let (pointer, pressed, down, shift) = ui.input(|i| {
            (i.pointer.interact_pos(), i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers.shift)
        });
        if let Some(pull) = self.pull {
            if let (true, Some(pos)) = (down, pointer) {
                // A click that shakes a little must not give the box a width.
                if ui.input(|i| i.pointer.is_decidedly_dragging()) {
                    self.pull_to(pull, view, pos, ui.input(|i| i.modifiers.shift || i.modifiers.alt));
                }
                self.box_on_screen(view).inspect(|c| ui.ctx().set_cursor_icon(text_box::grip_cursor(c, pull.grip)));
                return MouseUse::Text;
            }
            (self.pull, self.lined_up) = (None, None);
            // The grips are close to the last letter, so a click there is for the cursor.
            if ui.input(|i| i.pointer.primary_clicked())
                && let Some(at) = pointer.and_then(|pos| self.closest_index(view, pos))
            {
                self.set_cursor = Some(Cursor::at(at));
            }
            return if pull.ends_typing { MouseUse::Released } else { MouseUse::Text };
        }
        if bg.contains_pointer()
            && let (Some(pos), Some(corners)) = (pointer, self.box_on_screen(view))
            && let Some(grip) = text_box::grip_near(&corners, pos)
        {
            ui.ctx().set_cursor_icon(text_box::grip_cursor(&corners, grip));
            if pressed && bg.is_pointer_button_down_on() {
                self.start_pull(grip, view, pos, false);
                return MouseUse::Text;
            }
        }
        let hit = pointer.and_then(|pos| self.hit(visible, view.zoom, pos));
        let on_grip = pointer.zip(self.box_on_screen(view)).is_some_and(|(p, c)| text_box::grip_near(&c, p).is_some());
        if bg.contains_pointer() && hit.is_some() && !on_grip {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
        if pressed && bg.is_pointer_button_down_on() {
            let Some((page, p)) = hit else { return MouseUse::Elsewhere };
            let head = self.index_at(page, p);
            let anchor = if shift { self.last_cursor.anchor } else { head };
            self.mouse_anchor = Some(anchor);
            self.set_cursor = Some(Cursor { anchor, head });
        } else if let (true, Some(anchor), Some(pos)) = (down, self.mouse_anchor, pointer) {
            if let Some(head) = self.closest_index(view, pos)
                && ui.input(|i| i.pointer.is_decidedly_dragging())
            {
                self.set_cursor = Some(Cursor { anchor, head });
            }
        } else {
            self.mouse_anchor = None;
        }
        if bg.triple_clicked() {
            self.set_cursor = Some(Cursor { anchor: 0, head: self.text.chars().count() });
        } else if bg.double_clicked()
            && let Some((page, p)) = hit
        {
            self.set_cursor = Some(self.word_under(page, p));
        }
        if bg.secondary_clicked() {
            let Some((page, p)) = hit else { return MouseUse::Elsewhere };
            // What is chosen from the menu is for the selection if this is on it.
            let (i, cursor) = (self.index_at(page, p), self.last_cursor);
            if !cursor.marks() || !(cursor.range().start..=cursor.range().end).contains(&i) {
                self.set_cursor = Some(Cursor::at(i));
            }
        }
        MouseUse::Text
    }

    /// Character boundary closest to a screen position, which may be beside the
    /// text.
    fn closest_index(&self, view: &View, pos: Pos2) -> Option<usize> {
        // The page under the pointer, or the first one if it is on none.
        let is_beside = |page: &ObjectId| view.rect_of(*page).is_some_and(|r| r.y_range().contains(pos.y));
        let page = self.outlines(view.zoom).into_iter().map(|(page, _)| page).find(is_beside).unwrap_or(self.page);
        let p = to_page(&self.scene, view.rect_of(page)?, view.zoom, pos)?;
        Some(self.index_at(page, p))
    }

    /// Backspace leaves a list in steps. First it deletes the bullet of an item as
    /// a whole, because that is marked here. The line then goes to where the text in
    /// front of the list starts, and only after that it joins the one above.
    fn leave_list(&mut self, ui: &Ui) {
        let cursor = self.set_cursor.unwrap_or(self.last_cursor);
        if cursor.marks() || !ui.input(|i| i.modifiers.is_none() && i.key_pressed(Key::Backspace)) {
            return;
        }
        let head = cursor.head;
        if let Some(bullet) = self.flow.bullet_before(&self.text, head) {
            self.set_cursor = Some(Cursor { anchor: bullet.start, head: bullet.end });
            return;
        }
        let Some(&(x, y)) = self.carets.get(head) else { return };
        let is_below = head > 0 && self.carets[head - 1].1 > y + 1e-3;
        // While typing, Backspace deletes the space that was just typed.
        let is_wrapped = is_below && !self.is_typing;
        let is_indented = x - self.sides().0 > 0.5 * self.text_line().size;
        if is_indented && self.flow.can_leave_list(&self.text, head, is_wrapped) {
            // Another line break takes the place of the one in front, or of the space.
            self.set_cursor = Some(Cursor { anchor: head - 1, head });
            ui.input_mut(|i| {
                let is_key = |e: &egui::Event| matches!(e, egui::Event::Key { key: Key::Backspace, pressed: true, .. });
                if let Some(event) = i.events.iter_mut().find(|e| is_key(e)) {
                    *event = egui::Event::Text(OUTER.into());
                }
            });
        }
    }

    /// Screen position of a caret, or of a point above it: `up` is measured from
    /// the baseline, in parts of the font size.
    fn on_screen(&self, view: &View, i: usize, up: f64) -> Option<Pos2> {
        let ((x, y), up) = (self.carets[i], up * self.text_line().size);
        let (page, lift) = self.sheet_of(y);
        let on_page = self.lifted(lift).apply(self.frame().apply((x + self.slants[i] * up, y + up)));
        let in_view = self.scene.page_box.to_view().apply(on_page);
        view.rect_of(page).map(|rect| view_to_screen(rect, view.zoom, in_view))
    }

    /// The text field, a single invisible point at the cursor.
    fn show_field(&mut self, ui: &mut Ui, view: &View, wants_focus: bool) -> Field {
        // Without focus it would forget the selection, so repeat that then.
        let focused = ui.memory(|m| m.has_focus(self.field));
        if wants_focus {
            ui.memory_mut(|m| m.request_focus(self.field));
        }
        if !focused && self.set_cursor.is_none() {
            self.set_cursor = Some(self.last_cursor);
        }
        let wanted = if focused { self.set_cursor.take() } else { self.set_cursor };
        if let Some(cursor) = wanted {
            let mut state = egui::text_edit::TextEditState::load(ui.ctx(), self.field).unwrap_or_default();
            let (anchor, head) = (CCursor::new(cursor.anchor), CCursor::new(cursor.head));
            state.cursor.set_char_range(Some(CCursorRange::two(anchor, head)));
            state.store(ui.ctx(), self.field);
        }
        let head = self.last_cursor.head.min(self.carets.len() - 1);
        let home = self.on_screen(view, head, 0.0).unwrap_or(ui.clip_rect().center());
        let place = egui::UiBuilder::new().max_rect(Rect::from_min_size(home, Vec2::splat(1.0)));
        let before = self.text.clone();
        let output = ui
            .scope_builder(place, |ui| {
                let v = ui.visuals_mut();
                v.text_cursor.stroke = Stroke::NONE;
                v.selection.bg_fill = Color32::TRANSPARENT;
                v.selection.stroke = Stroke::NONE;
                egui::TextEdit::singleline(&mut self.text)
                    .id(self.field)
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
        Field { output, before, wanted }
    }

    /// The field does not know which hyphens and line breaks are its own, so
    /// correct what it has copied. Returns that if it was the marked text.
    fn clean_copied(&self, ui: &Ui, before: &str) -> Option<String> {
        let marked = self.last_cursor.range();
        let mut copied = None;
        ui.output_mut(|o| {
            for c in &mut o.commands {
                if let egui::OutputCommand::CopyText(text) = c {
                    let is_marked = before.chars().skip(marked.start).take(marked.len()).eq(text.chars());
                    *text = if is_marked { self.plain(marked.clone()) } else { text.replace([BREAK, OUTER], "\n") };
                    copied = is_marked.then(|| text.clone());
                }
            }
        });
        copied
    }

    /// Behind a line break that was just typed. In a list this can take several
    /// steps, whose texts are returned.
    fn begin_line(&mut self, ui: &Ui, field: &mut Field) -> Vec<String> {
        let Some(cursor) = field.output.state.cursor.char_range() else { return vec![] };
        // The space between two words is not needed at the start of a line.
        let at = cursor.primary.index.0;
        let mut chars: Vec<char> = self.text.chars().collect();
        if at > 0 && chars.get(at - 1) == Some(&BREAK) && chars.get(at) == Some(&' ') {
            chars.remove(at);
            self.text = chars.into_iter().collect();
        }
        let Some((steps, cursor)) = self.flow.new_item(&self.text, at) else { return vec![] };
        field.output.state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(cursor))));
        field.output.state.clone().store(ui.ctx(), self.field);
        steps
    }

    /// Take over the text of the field, which got there in some steps.
    fn follow_steps(&mut self, before: &str, steps: Vec<String>) {
        if self.text == before {
            return;
        }
        if steps.is_empty() {
            self.follow_change(before);
        }
        // One after the other, so that what is between them stays as it is.
        let mut last = before.to_string();
        for text in steps {
            self.text = text;
            self.follow_change(&last);
            last.clone_from(&self.text);
        }
    }

    /// Take over where the cursor is now.
    fn follow_cursor(&mut self, ui: &Ui, field: &Field, moved: Option<Way>) {
        let has_focus = ui.memory(|m| m.has_focus(self.field));
        let cursor = match field.output.state.cursor.char_range().filter(|_| has_focus) {
            Some(r) => Cursor { anchor: r.secondary.index.0, head: r.primary.index.0 },
            // Releasing the mouse takes the focus away for a moment. A
            // double-click must not lose its word by that.
            None => field.wanted.unwrap_or(self.last_cursor),
        };
        let cursor = cursor.up_to(self.carets.len() - 1);
        let is_put = cursor != self.last_cursor || field.wanted.is_some();
        self.is_typing = self.text != field.before || self.is_typing && !is_put;
        if cursor != self.last_cursor || self.text != field.before {
            (self.last_cursor, self.moved_at, self.follow) = (cursor, ui.input(|i| i.time), true);
            if !matches!(moved, Some(Way::Up | Way::Down)) {
                self.goal = None;
            }
        }
    }

    /// Selection, frame and cursor, drawn where the letters are.
    fn paint(&mut self, ui: &Ui, view: &View) {
        let l = self.text_line();
        let (low, high) = (l.descent, l.ascent);
        let marked = self.last_cursor.range();
        for row in self.rows() {
            let (from, to) = (row.start.max(marked.start), (row.end - 1).min(marked.end));
            if from < to {
                let points = [(from, low), (to, low), (to, high), (from, high)];
                let points = points.into_iter().filter_map(|(i, up)| self.on_screen(view, i, up)).collect();
                ui.painter().add(Shape::convex_polygon(points, ACCENT.gamma_multiply(0.3), Stroke::NONE));
            }
        }
        let to_view = self.scene.page_box.to_view();
        for (page, outline) in self.outlines(view.zoom) {
            let Some(rect) = view.rect_of(page) else { continue };
            let corner = |p| view_to_screen(rect, view.zoom, to_view.apply(p));
            let stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.6));
            text_box::paint(ui, &outline.map(corner), stroke);
        }
        if let Some(corners) = self.box_on_screen(view) {
            text_box::paint_grips(ui, &corners);
        }
        if let (Some(x), Some(rect)) = (self.lined_up, view.rect_of(self.page)) {
            align::paint_edge(ui, rect, x, view.zoom);
        }
        let head = self.last_cursor.head;
        let ends = self.on_screen(view, head, low).zip(self.on_screen(view, head, high));
        // A page that was just added has no place on the screen yet.
        if self.follow
            && let Some((a, b)) = ends
        {
            self.follow = false;
            let place = Rect::from_two_pos(a, b);
            if self.mouse_anchor.is_none() && self.pull.is_none() && !ui.clip_rect().contains_rect(place) {
                ui.scroll_to_rect(place.expand(40.0), None);
            }
        }
        /// Seconds for which the cursor is visible, and then invisible.
        const BLINK: f64 = 0.53;
        let phase = (ui.input(|i| i.time) - self.moved_at) / BLINK;
        if (phase as u64).is_multiple_of(2)
            && let Some((a, b)) = ends
        {
            ui.painter().line_segment([a, b], Stroke::new(2.0, ACCENT));
        }
        ui.ctx().request_repaint_after_secs(((1.0 - phase.fract()) * BLINK) as f32 + 0.01);
    }
}

const MARGIN: f32 = 28.0;
const PAGE_GAP: f32 = 18.0;
/// So many pages below the visible ones are drawn in advance, and so many above.
const PAGES_AHEAD: usize = 3;
const PAGES_BEHIND: usize = 1;
/// The page at this fraction of the view's height counts as the current one.
const CURRENT_LINE: f32 = 0.4;
pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 16.0;
const KNOB: f32 = 6.0;
const KNOB_DISTANCE: f32 = 26.0;

/// Page positions in the scrolled content. Sideways, a page only moves as far as
/// it does not fit into the view: one wide page does not make the others loose.
struct Layout {
    /// Top edge and size of each page.
    pages: Vec<(f32, Vec2)>,
    height: f32,
    view: Vec2,
}

impl Layout {
    fn new(sizes: &[(f64, f64)], zoom: f32, view: Vec2) -> Self {
        // Pages that fit into the view as a whole are centered vertically, too.
        let gaps = PAGE_GAP * sizes.len().saturating_sub(1) as f32;
        let height = sizes.iter().map(|s| s.1 as f32 * zoom).sum::<f32>() + gaps + 2.0 * MARGIN;
        let mut y = MARGIN + (view.y - height).max(0.0) / 2.0;
        let pages = sizes
            .iter()
            .map(|(w, h)| {
                let size = vec2(*w as f32, *h as f32) * zoom;
                let top = y;
                y += size.y + PAGE_GAP;
                (top, size)
            })
            .collect();
        Self { pages, height: height.max(view.y), view }
    }

    fn page_overhang(&self, size: Vec2) -> f32 {
        (size.x + 2.0 * MARGIN - self.view.x).max(0.0)
    }

    /// How much wider than the view the pages are that are visible when it is
    /// scrolled down to `top`.
    fn overhang(&self, top: f32) -> f32 {
        let is_visible = |(y, size): &&(f32, Vec2)| *y < top + self.view.y && y + size.y > top;
        self.pages.iter().filter(is_visible).map(|(_, size)| self.page_overhang(*size)).fold(0.0, f32::max)
    }

    /// Where a page is, with x from the left edge of the view and y from the top
    /// of the content. The view is `sideways` from the middle of the pages, and
    /// `overhang` is that of the content.
    fn place(&self, page: usize, sideways: f32, overhang: f32) -> Rect {
        let (top, size) = self.pages[page];
        let own = self.page_overhang(size);
        // The widest page also follows when the view is pulled past its edge.
        let moved = if own < overhang { sideways.clamp(-own / 2.0, own / 2.0) } else { sideways };
        Rect::from_min_size(Pos2::new((self.view.x - size.x) / 2.0 - moved, top), size)
    }

    /// Page closest to a height.
    fn at(&self, y: f32) -> usize {
        let is_above = |(top, size): &(f32, Vec2)| y < top + size.y + PAGE_GAP / 2.0;
        self.pages.iter().position(is_above).unwrap_or(self.pages.len() - 1)
    }
}

impl App {
    /// The frame around the text that is being edited, on its first page.
    pub(super) fn edited_frame(&self) -> Option<Quad> {
        let e = self.editor.as_ref()?;
        e.outlines(self.canvas.zoom).into_iter().find(|(page, _)| *page == e.page).map(|(_, outline)| outline)
    }

    /// Screen position of a point on a visible page.
    pub fn screen_pos(&self, page: ObjectId, p: Point) -> Option<Pos2> {
        let rect = self.page_rect(page)?;
        let in_view = self.open.as_ref()?.pdf.page_box(page).to_view().apply(p);
        Some(view_to_screen(rect, self.canvas.zoom, in_view))
    }

    /// Where a visible page is on screen.
    pub fn page_rect(&self, page: ObjectId) -> Option<Rect> {
        rect_of(&self.canvas.visible, page)
    }

    /// The visible page at a screen position, and where it is.
    pub(super) fn page_at(&self, pos: Pos2) -> Option<PlacedPage> {
        page_under(&self.canvas.visible, pos)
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
            let Vec2 { x: sideways, y: top } = self.canvas.offset;
            let at = Pos2::new(focus.x, top + focus.y);
            let i = before.at(at.y);
            let old = before.place(i, sideways, self.canvas.overhang.unwrap_or(0.0));
            let new = layout.place(i, 0.0, 0.0);
            let mut j = new.min + (at - old.min) / old.size() * new.size() - focus;
            if self.canvas.fit {
                j.x = 0.0;
                if top < before.pages[0].0 {
                    j.y = 0.0;
                }
            }
            jump = Some(j.to_vec2());
            self.canvas.zoom = zoom;
        }
        // A new file starts at the top, in the middle.
        if self.canvas.overhang.is_none() {
            jump = Some(Vec2::ZERO);
        }
        if std::mem::take(&mut self.canvas.center_request) {
            jump = Some(vec2(0.0, jump.unwrap_or(self.canvas.offset).y));
        }
        let went_to = self.canvas.go_to.take().and_then(|p| pages.iter().position(|q| *q == p));
        let down = std::mem::take(&mut self.canvas.go_down) * zoom;
        if let Some(i) = went_to {
            let x = jump.unwrap_or(self.canvas.offset).x;
            jump = Some(vec2(x, layout.pages[i].0 - PAGE_GAP + down));
            self.canvas.fit_page = i;
        }

        let target = jump.unwrap_or(self.canvas.offset);
        let overhang = layout.overhang(target.y.clamp(0.0, layout.height - area.height()));
        // Every file remembers for itself how far it is scrolled.
        let mut scroll = egui::ScrollArea::both().id_salt(open.id).auto_shrink(false);
        if self.canvas.overhang.replace(overhang) != Some(overhang) || jump.is_some() {
            // The content got wider or narrower on both sides: stay where we are.
            scroll = scroll.horizontal_scroll_offset((target.x + overhang / 2.0).clamp(0.0, overhang));
            // The scroll area would still spring back to the old edges.
            ui.spacing_mut().scroll.kinetic.rubber_band = false;
        }
        if let Some(j) = jump {
            scroll = scroll.vertical_scroll_offset(j.y.max(0.0));
            // A scroll animation that is still running aims at the old place.
            if let Some(id) = self.canvas.scroll_id {
                egui::containers::scroll_area::State::default().store(&self.ctx, id);
            }
        }
        let out = scroll.show_viewport(ui, |ui, viewport| {
            ui.set_min_size(vec2(area.width() + overhang, layout.height));
            let origin = ui.min_rect().min;
            let background = ui.interact(ui.clip_rect(), ui.scope_id().with("background"), Sense::click_and_drag());
            let mut near = HashSet::new();
            let mut visible = vec![];
            let sideways = area.left() - origin.x - overhang / 2.0;
            let place = |(i, id): (usize, &ObjectId)| PlacedPage {
                id: *id,
                rect: layout.place(i, sideways, overhang).translate(vec2(area.left(), origin.y)),
            };
            self.canvas.places = pages.iter().enumerate().map(place).collect();
            let mut shown: Option<(usize, usize)> = None;
            for (i, place) in self.canvas.places.iter().enumerate() {
                let PlacedPage { id, rect } = *place;
                if ui.is_rect_visible(rect.expand(1000.0)) {
                    near.insert(id);
                }
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                visible.push(*place);
                shown = Some((shown.map_or(i, |(first, _)| first), i));
                ui.painter().rect_filled(rect, 0, Color32::WHITE);
                if let Some(open) = &self.open {
                    self.textures.page(ui, &open.pdf, id, rect);
                }
                ui.painter().rect_stroke(rect, 0, (1.0, theme::palette(ui).page_border), egui::StrokeKind::Outside);
            }
            if let (Some((first, last)), Some(open)) = (shown, &self.open) {
                let below = self.canvas.places.iter().skip(last + 1).take(PAGES_AHEAD);
                let above = self.canvas.places[..first].iter().rev().take(PAGES_BEHIND);
                for place in below.chain(above) {
                    near.insert(place.id);
                    self.textures.prepare(ui.ctx(), &open.pdf, place.id, place.rect.size());
                }
            }
            self.textures.retain(&near, &self.canvas.near_thumbs);
            self.canvas.current = layout.at(viewport.top() + viewport.height() * CURRENT_LINE);
            let places = std::mem::take(&mut self.canvas.places);
            self.show_found(ui, &visible, &places);
            self.canvas.places = places;
            self.interact(ui, &background, &visible);
            self.canvas.visible = visible;
        });
        self.canvas.scroll_id = Some(out.id);
        let offset = out.state.clamped_offset() - vec2(overhang / 2.0, 0.0);
        if let Some(i) = went_to {
            self.canvas.arrived = Some((pages[i], offset));
        } else if self.canvas.fit && zoom != old_zoom {
            // Fitting to another width is not a move of the user.
            self.canvas.arrived = self.canvas.arrived.map(|(page, _)| (page, offset));
        }
        let stays = |(page, at): &(ObjectId, Vec2)| (at.y - offset.y).abs() < 1.0 && self.page_rect(*page).is_some();
        self.canvas.arrived = self.canvas.arrived.filter(stays);
        if let Some(i) = self.canvas.arrived.and_then(|(page, _)| pages.iter().position(|p| *p == page)) {
            self.canvas.current = i;
        }
        if !self.canvas.fit || (jump.is_none() && offset.y != self.canvas.offset.y) {
            self.canvas.fit_page = self.canvas.current;
        }
        self.canvas.offset = offset;
    }

    // ---- selecting and dragging ------------------------------------------

    fn interact(&mut self, ui: &mut Ui, bg: &egui::Response, visible: &[PlacedPage]) {
        if bg.is_pointer_button_down_on() {
            self.sidebar.leave();
        }
        let link = self.link_below(ui, bg, visible);
        if let Some(target) = &link
            && bg.clicked()
            && !bg.double_clicked()
            && !bg.triple_clicked()
        {
            self.open_link(target);
        }
        if self.settings.read_mode {
            self.read(ui, bg, visible, link.is_some());
            return;
        }
        // While typing, the mouse places the cursor. A click anywhere else
        // finishes the text and then counts as a normal click.
        if self.editor.is_some() && self.type_text(ui, bg, visible) == MouseUse::Text {
            self.text_menu(bg);
            return;
        }
        let pointer = bg.hover_pos().or(bg.interact_pointer_pos());
        let on_page = |pos: Pos2| page_under(visible, pos);
        if self.placing_text {
            self.place_text(ui, bg, pointer.and_then(on_page));
            return;
        }
        if self.handwriting.is_some() {
            self.write(ui, bg, visible);
            return;
        }
        if self.drawing.is_some() {
            self.draw(ui, bg, visible);
            return;
        }

        let handles = self.handles(visible);
        let is_grip = |p: Pos2| {
            let grabbed = handles.as_ref().and_then(|h| h.grab(p));
            grabbed.is_some_and(|d| !matches!(d, Drag::Move { .. }))
        };
        if self.mark_area(ui, bg, visible, is_grip) {
            return;
        }
        if bg.drag_started_by(PointerButton::Primary)
            && let Some(press) = ui.input(|i| i.pointer.press_origin())
            && self.field_at(press, visible).is_none()
        {
            self.start_drag(press, handles.as_ref(), visible);
        }
        if bg.dragged_by(PointerButton::Primary)
            && let (Some(drag), Some(now)) = (self.canvas.drag, bg.interact_pointer_pos())
        {
            self.continue_drag(drag, now, visible);
        }
        if let (Some(aligned), Some(selected)) = (self.canvas.aligned, &self.selected)
            && let Some(page) = visible.iter().find(|p| p.id == selected.page)
        {
            aligned.paint(ui, *page, self.canvas.zoom);
        }
        if bg.drag_stopped() {
            self.canvas.drag = None;
            self.canvas.aligned = None;
            self.finish_adjust();
        }
        let on_field = self.canvas.drag.is_none() && self.show_form(ui, bg, visible);
        // A click on a grip was meant for that, unless something else is there.
        let is_on_grip = |app: &mut App| {
            pointer.is_some_and(|p| is_grip(p) && app.pick(p, page_under(visible, p)).is_none())
        };
        if (bg.clicked() || bg.double_clicked()) && !on_field && link.is_none() && !is_on_grip(self) {
            self.click(pointer, bg.double_clicked(), visible);
        }

        if bg.secondary_clicked() {
            self.canvas.menu = None;
            if let Some((pos, page)) = pointer.and_then(|p| Some((p, on_page(p)?))) {
                if !self.is_on_group(pos, page) && self.type_at(pos, page) {
                    self.text_menu(bg);
                    return;
                }
                let (can_paste, can_copy) = ((self.can_paste)(), self.selected.is_some());
                self.canvas.menu = Some(PageMenu { at: (pos, page), can_paste, can_copy });
            }
        }
        self.page_menu(bg);

        if let Some(pos) = pointer.filter(|_| self.canvas.drag.is_none() && !on_field && link.is_none()) {
            self.hover(ui, pos, handles.as_ref(), visible);
        }
        if self.editor.is_none()
            && let Some(SelectionHandles { to_screen, .. }) = handles
        {
            self.paint_handles(ui, &to_screen);
        }
    }

    /// The handles of what is selected, if its page is visible.
    fn handles(&mut self, visible: &[PlacedPage]) -> Option<SelectionHandles> {
        let page = self.selected.as_ref()?.page;
        let to_screen = to_screen(&*self.scene(page)?, rect_of(visible, page)?, self.canvas.zoom);
        let kind = self.shape().map(|s| s.kind);
        let quad = self.placement()?.quad;
        let frame = self.selected_frame(&quad);
        Some(SelectionHandles { handles: Handles::new(&quad, frame.as_ref(), &to_screen, kind), to_screen })
    }

    /// Start a drag: on a handle, on the selection, or on something new.
    fn start_drag(&mut self, press: Pos2, handles: Option<&SelectionHandles>, visible: &[PlacedPage]) {
        // Not the current position: a drag is only recognized after a few
        // pixels, and those must not get lost.
        self.canvas.drag_from = press;
        self.canvas.aligned = None;
        let grabbed = handles.and_then(|h| h.grab(press));
        if let Some(Drag::Width(side)) = grabbed {
            self.canvas.drag = None;
            self.pull_side(side, press);
            return;
        }
        self.canvas.drag = grabbed;
        if grabbed.is_none() {
            self.finish_edits();
            let page = page_under(visible, press);
            // Nobody who points at text means the picture that shows it.
            let is_scan = self.scan_under(press, page).is_some();
            self.selected = if is_scan { None } else { self.pick_or_box(press, page) };
            self.canvas.drag = self.selected.is_some().then_some(Drag::Move { total: (0.0, 0.0) });
        }
        let angle = self.placement().map(|p| p.angle);
        if let (Some(Drag::Rotate { before, .. }), Some(angle)) = (&mut self.canvas.drag, angle) {
            *before = angle;
        }
    }

    /// Pull at the side of the box of the selected text.
    fn pull_side(&mut self, side: Side, press: Pos2) {
        self.finish_adjust();
        let Some(Selected { page, sel }) = self.selected.clone() else { return };
        let lines = self.scene(page).and_then(|s| text_box::whole_lines(&s, &sel));
        let Some(lines) = lines else { return };
        self.selected = Some(Selected { page, sel: Selection::Paragraph(lines) });
        self.start_typing(None, None);
        let view = View { zoom: self.canvas.zoom, pages: self.canvas.places.clone() };
        if let Some(e) = &mut self.editor {
            e.start_pull(Grip::Side(side), &view, press, true);
        }
    }

    fn continue_drag(&mut self, drag: Drag, now: Pos2, visible: &[PlacedPage]) {
        // A drag may begin on something selected in this very frame.
        let page = self.selected.as_ref().map(|s| s.page);
        let rect = page.and_then(|p| rect_of(visible, p));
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

    fn click(&mut self, pointer: Option<Pos2>, is_double: bool, visible: &[PlacedPage]) {
        let on_page = |pos: Pos2| page_under(visible, pos);
        let hit = pointer.and_then(|p| self.pick_or_box(p, on_page(p)));
        let is_text = hit.as_ref().is_some_and(|h| h.sel.is_text());
        if is_text && hit == self.selected {
            // Second click on the same text: start typing right there. A
            // double-click marks the word.
            let at = pointer.and_then(|p| Some((p, on_page(p)?.rect)));
            self.edit_text_at(at);
            if is_double
                && let (Some(e), Some((pos, rect))) = (&mut self.editor, at)
                && let Some(p) = to_page(&e.scene, rect, self.canvas.zoom, pos)
            {
                e.set_cursor = Some(e.word_under(e.page, p));
            }
        } else {
            self.finish_edits();
            // Like other text, that of a scan comes before the picture behind it.
            if let Some((pos, page)) = pointer.and_then(|p| Some((p, on_page(p)?)))
                && let Some(line) = self.scan_under(pos, Some(page))
                && self.type_in_scan(line, pos, page)
            {
                return;
            }
            // The click may have ended an edit that moved things around.
            self.selected = pointer.and_then(|p| self.pick_or_box(p, on_page(p)));
        }
    }

    /// Outline what a click would select, or show what a handle does.
    fn hover(&mut self, ui: &Ui, pos: Pos2, handles: Option<&SelectionHandles>, visible: &[PlacedPage]) {
        let over_handle = handles.and_then(|h| h.grab(pos));
        match over_handle {
            Some(Drag::Rotate { .. }) => ui.ctx().set_cursor_icon(CursorIcon::Grab),
            Some(Drag::Scale { .. } | Drag::Width(_)) => {
                if let Some(h) = handles
                    && let Some(grip) = text_box::grip_near(&h.handles.corners, pos)
                {
                    ui.ctx().set_cursor_icon(text_box::grip_cursor(&h.handles.corners, grip));
                }
            }
            Some(Drag::Stretch { sides, .. }) => {
                if let Some(h) = handles {
                    ui.ctx().set_cursor_icon(h.handles.cursor(sides));
                }
            }
            _ if ui.input(|i| i.modifiers.shift) => ui.ctx().set_cursor_icon(CursorIcon::Crosshair),
            _ => {
                let page = page_under(visible, pos);
                let hit = self.pick_or_box(pos, page);
                if let Some(line) = self.scan_under(pos, page)
                    && let Some(page) = page
                    && let Some(scene) = self.scene(page.id)
                {
                    // A click starts typing in it.
                    ui.ctx().set_cursor_icon(CursorIcon::Text);
                    let to_view = scene.page_box.to_view();
                    let corner = |p: Point| view_to_screen(page.rect, self.canvas.zoom, to_view.apply(p));
                    let points = scene.scanned_lines[line].quad().map(corner);
                    ui.painter().add(Shape::closed_line(points.to_vec(), Stroke::new(1.0, ACCENT.gamma_multiply(0.6))));
                } else if let (Some(hit), Some(PlacedPage { rect, .. })) = (hit, page)
                    && let Some(scene) = self.scene(hit.page)
                {
                    let zoom = self.canvas.zoom as f64;
                    ui.ctx().set_cursor_icon(CursorIcon::Move);
                    let m = scene.page_box.to_view().then(&Affine::scale(zoom, zoom));
                    let quad = self.outline_of(&scene, &hit.sel).map(|p| m.apply(p));
                    let points = quad.map(|(x, y)| rect.min + vec2(x as f32, y as f32));
                    // Beside a line instead of on it.
                    let points = if hit.sel.is_text() { points } else { grown(&points, 2.0) };
                    let stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.6));
                    ui.painter().add(Shape::closed_line(points.to_vec(), stroke));
                }
                // All of it can be dragged, also where there is nothing between its parts.
                if self.has_group() && matches!(over_handle, Some(Drag::Move { .. })) {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                }
            }
        }
    }

    /// Where they are now: a drag in this frame has moved them.
    fn paint_handles(&mut self, ui: &Ui, to_screen: &Affine) {
        let Some(p) = self.placement() else { return };
        if self.has_group() {
            self.paint_selected(ui, to_screen);
            if matches!(self.canvas.drag, Some(Drag::Move { .. })) {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
        }
        let frame = self.selected_frame(&p.quad);
        let h = Handles::new(&p.quad, frame.as_ref(), to_screen, self.shape().map(|s| s.kind));
        h.paint(ui);
        if matches!(self.canvas.drag, Some(Drag::Rotate { .. })) {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let label = format!("{:.1}°", p.angle);
            let at = h.knob + vec2(14.0, -14.0);
            let font = FontId::proportional(14.0);
            let galley = ui.painter().layout_no_wrap(label, font, Color32::WHITE);
            let back = Align2::LEFT_BOTTOM.anchor_size(at, galley.size()).expand(5.0);
            ui.painter().rect_filled(back.expand2(vec2(3.0, 0.0)), 6, theme::palette(ui).toast);
            ui.painter().galley(back.min + Vec2::splat(5.0), galley, Color32::WHITE);
        }
    }

    pub(super) fn pick(&mut self, pos: Pos2, page: Option<PlacedPage>) -> Option<Selected> {
        let PlacedPage { id: page, rect } = page?;
        let scene = self.scene(page)?;
        let p = to_page(&scene, rect, self.canvas.zoom, pos)?;
        let slack = 2.0 / self.canvas.zoom as f64;
        scene.hit(p, self.granularity, slack).map(|sel| Selected { page, sel })
    }

    /// Continue a drag from page point `a` to `b`.
    fn drag_to(&mut self, drag: Drag, a: Point, b: Point) {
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
                // Both keys are for moving exactly like the mouse.
                let t = if mods.shift || mods.alt {
                    self.canvas.aligned = None;
                    t
                } else {
                    self.align_moved(t)
                };
                self.apply_total("Move", Affine::translate(t.0, t.1));
            }
            Drag::Rotate { center, raw, before } => {
                let angle = |p: Point| (p.1 - center.1).atan2(p.0 - center.0).to_degrees();
                let step = (angle(b) - angle(a) + 180.0).rem_euclid(360.0) - 180.0;
                let raw = raw + step * fine;
                self.canvas.drag = Some(Drag::Rotate { center, raw, before });
                // Shift snaps to 15°, otherwise 0.1° steps give clean numbers.
                let grid = if mods.shift { 15.0 } else { 0.1 };
                let target = ((before - raw) / grid).round() * grid;
                self.apply_total("Rotate", Affine::rotate_deg(before - target).around(center));
            }
            Drag::Width(_) => {}
            Drag::Scale { anchor, corner } => {
                let current = self.adjust.as_ref().map_or(1.0, |a| a.m.det().abs().sqrt());
                let step = text_box::factor((b.0 - a.0, b.1 - a.1), (corner.0 - anchor.0, corner.1 - anchor.1)) - 1.0;
                let k = (current + step * fine).max(0.02);
                self.apply_total("Resize", Affine::scale(k, k).around(anchor));
            }
            Drag::Stretch { quad, sides, mut total } => {
                total.0 += (b.0 - a.0) * fine;
                total.1 += (b.1 - a.1) * fine;
                self.canvas.drag = Some(Drag::Stretch { quad, sides, total });
                // How much longer each side gets.
                let factor = |to: Point, side: i8| {
                    let (dx, dy) = (to.0 - quad[0].0, to.1 - quad[0].1);
                    let length = dx.hypot(dy).max(1e-6);
                    let by = (total.0 * dx + total.1 * dy) / length * side as f64;
                    if side == 0 { 1.0 } else { ((length + by) / length).max(SMALLEST.min(length) / length) }
                };
                let mut k = (factor(quad[1], sides.0), factor(quad[3], sides.1));
                // Shift keeps the proportions.
                if mods.shift && sides.0 != 0 && sides.1 != 0 {
                    let larger = if (k.0 - 1.0).abs() > (k.1 - 1.0).abs() { k.0 } else { k.1 };
                    k = (larger, larger);
                }
                let fixed = |side: i8| if side < 0 { 1.0 } else { 0.0 };
                self.apply_total("Resize", stretch(&quad, k, (fixed(sides.0), fixed(sides.1))));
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
        self.start_typing(at, None);
    }

    pub(super) fn start_typing(&mut self, at: Option<(Pos2, Rect)>, added: Option<(Rc<Scene>, Added)>) {
        let Some(Selected { page, sel }) = self.selected.clone() else { return };
        let Some(scene) = self.scene(page) else { return };
        // Always whole lines, so the cursor can go anywhere in them.
        let (line, units, flow) = match sel {
            Selection::Text { line, units } => {
                let flow = Flow::of(&scene, line);
                // Who changes only a word wants the rest of a table to stay.
                let is_word = matches!(self.granularity, Granularity::Word | Granularity::Letter);
                (line, units, if is_word { flow.with_columns(&scene) } else { flow.with_columns_of_row(&scene) })
            }
            Selection::Paragraph(lines) => {
                let flow = Flow::whole(&scene, &lines).with_columns_of_row(&scene);
                (lines[0], 0..scene.lines[lines[0]].units.len(), flow)
            }
            Selection::Picture(_) | Selection::Drawing(_) | Selection::Group(_) => return,
        };
        let edited = if flow.whole { &flow.lines[..] } else { &[line] };
        // Bullets are often from a font that does not say what they are.
        let is_known = |(nth, l): (usize, &usize)| scene.is_readable(*l) || flow.is_mark(nth);
        if !edited.iter().enumerate().all(is_known) {
            self.error(anyhow::anyhow!(
                "This PDF does not say which letters this text contains, so it cannot be retyped. \
                 You can still move, turn, resize, recolor or delete it."
            ));
            return;
        }
        let segments = flow.segments(&scene);
        let room = self.room_below(&scene, &flow.lines);
        let Some(open) = &mut self.open else { return };
        // Without a change this only finds out where the letters are.
        let (carets, slants) = match edit::retype(&mut open.pdf, &scene, &flow, &segments, &Format::default(), None) {
            Ok(typed) => (typed.carets, typed.slants),
            Err(e) => return self.error(e),
        };
        let count = |r: Range<usize>| scene.text(line, r).chars().count();
        let visible = segments[0].text.chars().count();
        let chosen = Cursor { anchor: count(0..units.start), head: count(0..units.end) }.up_to(visible);
        let now = self.ctx.input(|i| i.time);
        // A selected word or letter is replaced by typing.
        let is_new = matches!(added, Some((_, Added::New(_))));
        let is_part = !matches!(self.granularity, Granularity::Paragraph | Granularity::Line) || is_new;
        let end = carets.len() - 1;
        let mut editor = TextEditor {
            page,
            line,
            text: String::new(),
            segments,
            flow,
            goal: None,
            touched: false,
            is_typing: false,
            is_reopened: false,
            format: Format::default(),
            shown_format: Format::default(),
            carets,
            slants,
            cuts: vec![],
            room,
            made_room: self.settings.make_room,
            new_pages: 0,
            notes: Notes::default(),
            field: egui::Id::unique(("page_text", now.to_bits())),
            set_cursor: Some(if is_part { chosen } else { Cursor::at(end) }),
            mouse_anchor: None,
            pull: None,
            edges: None,
            lined_up: None,
            last_cursor: Cursor::default(),
            moved_at: now,
            follow: false,
            add_line: false,
            menu: TextMenu::default(),
            added,
            scene,
        };
        editor.text = editor.old_text();
        if let Some((pos, rect)) = at.filter(|_| !is_part) {
            editor.put_cursor(rect, self.canvas.zoom, pos);
        }
        if !editor.flow.whole {
            let units = 0..editor.scene.lines[line].units.len();
            self.selected = Some(Selected { page, sel: Selection::Text { line, units } });
        }
        self.editor = Some(editor);
    }

    /// The recognized line of a scan at a screen position, unless there is real text.
    fn scan_under(&mut self, pos: Pos2, page: Option<PlacedPage>) -> Option<usize> {
        if self.pick_or_box(pos, page).is_some_and(|h| h.sel.is_text()) {
            return None;
        }
        let page = page?;
        let scene = self.scene(page.id)?;
        scene.scanned_at(to_page(&scene, page.rect, self.canvas.zoom, pos)?)
    }

    /// Make text of a recognized line, with the cursor at a screen position. The scan
    /// only changes if something is typed. Returns false if that is not possible.
    fn type_in_scan(&mut self, line: usize, pos: Pos2, page: PlacedPage) -> bool {
        let Some(before) = self.scene(page.id) else { return false };
        let Some(open) = &mut self.open else { return false };
        let traced = edit::trace_line(&mut open.pdf, &before, line, &self.engine);
        let traced = match traced.and_then(|t| edit::put_traced(&mut open.pdf, &before, line, &t).map(|_| t)) {
            Ok(traced) => traced,
            Err(e) => {
                open.pdf.rollback();
                self.error(e);
                return false;
            }
        };
        let added = Added::Traced(line, traced);
        let Some(scene) = self.scene(page.id) else { return false };
        let Some(line) = scene.lines.iter().position(|l| l.runs.contains(&(scene.runs.len() - 1))) else { return false };
        let units = 0..scene.lines[line].units.len();
        self.selected = Some(Selected { page: page.id, sel: Selection::Text { line, units } });
        self.start_typing(None, Some((before, added)));
        if let Some(e) = &mut self.editor {
            e.put_cursor(page.rect, self.canvas.zoom, pos);
        }
        true
    }

    /// The text being typed and the cursor in it, for `type_again`.
    pub(super) fn typed(&self) -> Option<(String, Cursor)> {
        self.editor.as_ref().map(|e| (e.text.clone(), e.set_cursor.unwrap_or(e.last_cursor)))
    }

    /// Go on typing after a change to the page, with the same letters marked.
    pub(super) fn type_again(&mut self, (text, cursor): (String, Cursor)) {
        self.start_typing(None, None);
        let Some(e) = &mut self.editor else { return };
        if e.text.trim_end() != text.trim_end() {
            self.finish_text_editor(Ending::Discard);
            return;
        }
        let cursor = cursor.up_to(e.carets.len() - 1);
        (e.set_cursor, e.last_cursor, e.is_reopened) = (Some(cursor), cursor, true);
    }

    /// Whether the text being edited has other letters than before.
    pub(super) fn has_typed_text(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.text != e.old_text())
    }

    /// Whether text is only open for typing, without any change so far. Undo then
    /// means what was done before. Text that was just added is a change itself.
    pub(super) fn is_text_unchanged(&self) -> bool {
        let is_unchanged = |e: &TextEditor| !e.is_new() && e.text == e.old_text() && e.format == Format::default();
        self.editor.as_ref().is_some_and(is_unchanged)
    }

    /// Whether the text was only opened again and nothing has happened since.
    /// Redo then means what was undone before.
    pub(super) fn is_just_reopened(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.is_reopened && !e.touched && e.format == Format::default())
    }

    /// Start typing in the text at a screen position on a page. Returns false if
    /// there is none.
    pub(super) fn type_at(&mut self, pos: Pos2, page: PlacedPage) -> bool {
        self.finish_edits();
        self.selected = self.pick(pos, Some(page));
        if self.selected.as_ref().is_none_or(|s| !s.sel.is_text()) {
            return false;
        }
        self.edit_text_at(Some((pos, page.rect)));
        if let Some(e) = &mut self.editor {
            // Not the whole word, which a new line would replace.
            e.put_cursor(page.rect, self.canvas.zoom, pos);
        }
        true
    }

    /// What is below these lines, on this page and those that continue it.
    pub(super) fn room_below(&mut self, scene: &Scene, lines: &[usize]) -> Option<Room> {
        let pdf = &self.open.as_ref()?.pdf;
        let pages = pdf.pages();
        let at = pages.iter().position(|p| *p == scene.page)?;
        // Footers are recognized by being on other pages as well.
        let near: Vec<ObjectId> = pages[at.saturating_sub(2)..pages.len().min(at + 3)].to_vec();
        let mut after = vec![];
        let mut last = scene.page;
        while let Some((page, gap)) = pdf.continuation(last) {
            after.push((page, gap));
            last = page;
        }
        let near = near.into_iter().filter(|p| *p != scene.page);
        let near: Vec<Rc<Scene>> = near.filter_map(|p| self.scene(p)).collect();
        let after: Vec<_> = after.into_iter().map_while(|(p, gap)| Some((self.scene(p)?, gap))).collect();
        Room::new(&self.open.as_ref()?.pdf, scene, lines, &near, &after)
    }

    /// Mouse, keyboard and cursor of the text being typed. A click elsewhere ends
    /// it and still has to be handled.
    fn type_text(&mut self, ui: &mut Ui, bg: &egui::Response, visible: &[PlacedPage]) -> MouseUse {
        if let Some(e) = self.editor.as_ref().filter(|e| e.pull.is_some() && e.edges.is_none()) {
            let (page, scene, own) = (e.page, e.scene.clone(), e.flow.lines.clone());
            let edges = self.edges_for(page, &scene, &own);
            self.editor.as_mut().unwrap().edges = Some(edges);
        }
        let Some(e) = &mut self.editor else { return MouseUse::Elsewhere };
        let view = View { zoom: self.canvas.zoom, pages: self.canvas.places.clone() };
        match e.follow_mouse(ui, bg, visible, &view) {
            MouseUse::Text => {}
            MouseUse::Elsewhere => {
                self.finish_text_editor(Ending::Keep);
                self.selected = None;
                return MouseUse::Elsewhere;
            }
            MouseUse::Released => {
                self.finish_text_editor(Ending::Keep);
                return MouseUse::Text;
            }
        }

        // Keys may be meant for a number in the panel or in an open menu.
        let in_menu = egui::Popup::is_any_open(ui.ctx());
        let elsewhere = ui.memory(|m| m.focused()).is_some_and(|id| id != e.field);
        let has_keys = !self.number_has_keys && self.typing.is_none() && !(in_menu && elsewhere);
        let add_line = std::mem::take(&mut e.add_line);
        if add_line {
            ui.input_mut(|i| i.events.push(egui::Event::Text(BREAK.into())));
        }
        let pressed_new_line = (has_keys || add_line) && ui.input_mut(|i| type_breaks(&mut i.events));
        let mut moved = None;
        if has_keys {
            if let Some(ending) = ending_key(ui, in_menu) {
                self.finish_text_editor(ending);
                return MouseUse::Text;
            }
            if let Some((way, marks)) = moving_key(ui) {
                let head = e.cursor_after(way);
                e.set_cursor = Some(Cursor { anchor: if marks { e.last_cursor.anchor } else { head }, head });
                moved = Some(way);
            }
            e.leave_list(ui);
        }

        let wants_focus = self.confirm.is_none() && has_keys;
        let mut field = e.show_field(ui, &view, wants_focus);
        if let Some(text) = e.clean_copied(ui, &field.before) {
            // At once, because text that was cut is still on the page now.
            let marked = e.last_cursor.range();
            self.remember_typed(&text, &marked);
        }
        let Some(e) = &mut self.editor else { return MouseUse::Text };
        let steps = if pressed_new_line || add_line { e.begin_line(ui, &mut field) } else { vec![] };
        e.follow_steps(&field.before, steps);
        let is_changed = e.touched || e.format != Format::default();
        let is_outdated = e.format != e.shown_format || is_changed && e.made_room != self.settings.make_room;
        if e.text != field.before || is_outdated {
            // The page was already drawn in this frame.
            ui.ctx().request_repaint();
            if !self.write_typed() {
                return MouseUse::Text;
            }
        }
        if let Some(e) = &mut self.editor {
            e.follow_cursor(ui, &field, moved);
            e.paint(ui, &view);
        }
        MouseUse::Text
    }

    /// Bring the page in line with the text editor. If that is not possible,
    /// typing ends and this returns false.
    pub(super) fn write_typed(&mut self) -> bool {
        let (Some(e), Some(open)) = (&mut self.editor, &mut self.open) else { return true };
        open.pdf.rollback();
        e.shown_format = e.format.clone();
        let units = 0..e.scene.lines[e.line].units.len();
        let added = match &e.added {
            Some((page, Added::New(text))) => edit::add_text(&mut open.pdf, page, text),
            Some((page, Added::Traced(replaced, line))) => edit::put_traced(&mut open.pdf, page, *replaced, line),
            None => Ok(()),
        };
        if e.flow.whole {
            flow::change(&mut e.segments, &e.text);
        } else {
            e.segments[0].text = e.text.clone();
        }
        e.made_room = self.settings.make_room;
        let room = e.room.as_ref().filter(|_| e.made_room);
        match added.and_then(|_| edit::retype(&mut open.pdf, &e.scene, &e.flow, &e.segments, &e.format, room)) {
            Ok(new) => {
                (e.carets, e.slants, e.cuts) = (new.carets, new.slants, new.cuts);
                let more_pages = new.new_pages.saturating_sub(std::mem::replace(&mut e.new_pages, new.new_pages));
                let own = &e.scene.fonts[e.scene.run_of(e.line, &units).font].name;
                let hint = if new.notes == e.notes {
                    (more_pages > 0).then(|| new_pages_hint(more_pages))
                } else if !new.notes.missing.is_empty() {
                    let list: String = new.notes.missing.iter().collect();
                    Some(format!("No font on this computer has: {list}"))
                } else {
                    // The very same font from this computer is no news.
                    let other = new.notes.substitute.as_ref().filter(|f| *f != own);
                    let other = other.map(|f| format!("The PDF's font lacks some of these letters, using {f} for them"));
                    let leaves_box = new.notes.leaves_box && !e.notes.leaves_box;
                    let lacking = new.notes.lacking.as_ref().filter(|_| new.notes.lacking != e.notes.lacking);
                    let lacking = lacking.map(|f| format!("{f} lacks some of these letters, so those words keep their font"));
                    lacking.or(other).filter(|_| new.notes.substitute != e.notes.substitute).or_else(|| {
                        leaves_box.then(|| "The box or table around this text does not grow with it".into())
                    })
                };
                e.notes = new.notes;
                if let Some(h) = hint {
                    self.notify(h);
                }
                true
            }
            Err(err) => {
                self.finish_text_editor(Ending::Discard);
                self.error(err);
                false
            }
        }
    }

    /// Color and font of the marked text, or else of where the text begins.
    pub(super) fn typed_look(&mut self) -> Option<(Rgb, String)> {
        let e = self.editor.as_ref()?;
        if e.text.trim().is_empty() {
            return None;
        }
        let (i, page, at) = e.sample();
        let (chosen, first, line) = (e.format.color.at(i).copied(), e.scene.clone(), e.line);
        let scene = self.scene(page)?;
        // Where a space is, there may be nothing on the page.
        let (scene, line, units) = match scene.hit(at, Granularity::Letter, 0.0) {
            Some(Selection::Text { line, units }) => (scene, line, units),
            _ => (first, line, 0..1),
        };
        let run = scene.run_of(line, &units);
        Some((chosen.or(run.color).unwrap_or([0.0; 3]), scene.fonts[run.font].name.clone()))
    }

    /// The letters of a part of the text that is being typed, as ranges of units in
    /// the lines of the page.
    pub(super) fn typed_letters(&mut self, part: &Range<usize>) -> Option<(Rc<Scene>, Letters)> {
        let (page, points) = self.editor.as_ref()?.points_in(part)?;
        let scene = self.scene(page)?;
        let mut out = Letters::new();
        for p in points {
            let Some(Selection::Text { line, units }) = scene.hit(p, Granularity::Letter, 0.0) else { continue };
            match out.iter_mut().find(|(l, _)| *l == line) {
                Some((_, all)) => *all = all.start.min(units.start)..all.end.max(units.end),
                None => out.push((line, units)),
            }
        }
        // Hyphens that divide a word at the end of a line are not in the typed text.
        let last = out.len().checked_sub(1)?;
        for (i, (line, units)) in out.iter_mut().enumerate() {
            if i > 0 {
                units.start = 0;
            }
            if i < last {
                units.end = scene.lines[*line].units.len();
            }
        }
        Some((scene, out))
    }

    /// The menu of a right-click on the text that is edited.
    fn text_menu(&mut self, bg: &egui::Response) {
        let Some(e) = &mut self.editor else { return };
        if bg.secondary_clicked() {
            e.menu = TextMenu { copy: e.to_copy(self.granularity), can_paste: (self.can_paste)(), at: None };
            let pos = bg.hover_pos().or(bg.interact_pointer_pos());
            e.menu.at = pos.and_then(|p| Some((p, page_under(&self.canvas.visible, p)?)));
        }
        let (mut copied, mut paste, mut turn) = (None, None, None);
        theme::context_menu(bg).show(|ui| {
            if let Some((label, text, part)) = &e.menu.copy
                && ui.add(egui::Button::new(*label).shortcut_text(ui.ctx().format_shortcut(&COPY))).clicked()
            {
                ui.ctx().copy_text(text.clone());
                copied = Some((text.clone(), part.clone()));
                ui.close();
            }
            if e.menu.can_paste && paste_button(ui) {
                paste = Some(e.menu.at);
            }
            if ui.add(egui::Button::new("Add new line").shortcut_text("Shift+Enter")).clicked() {
                e.add_line = true;
                ui.ctx().request_repaint();
                ui.close();
            }
            if let Some((_, page)) = e.menu.at {
                ui.separator();
                if let Some(degrees) = rotate_entries(ui, "page") {
                    turn = Some((page.id, degrees));
                    ui.close();
                }
            }
        });
        if let Some((text, part)) = copied {
            self.remember_typed(&text, &part);
        }
        // Text goes to the cursor, but a picture to where the menu was opened.
        if let Some(at) = paste {
            self.paste_next_at(at);
        }
        if let Some((page, degrees)) = turn {
            self.rotate_page(page, degrees);
        }
    }

    pub(super) fn is_new_text(&self) -> bool {
        self.editor.as_ref().is_some_and(TextEditor::is_new)
    }

    /// Close the text editor, keeping or discarding what was typed.
    pub(super) fn finish_text_editor(&mut self, ending: Ending) {
        // A number in the panel may have been completed by the click that ends this.
        if ending == Ending::Keep && self.editor.as_ref().is_some_and(|e| e.format != e.shown_format) && !self.write_typed() {
            return;
        }
        let Some(e) = self.editor.take() else { return };
        let Some(open) = &mut self.open else { return };
        let is_blank = e.text.trim().is_empty();
        // A line of a scan stays a picture until it is changed.
        let is_unused = match &e.added {
            Some((_, Added::New(_))) => is_blank || !e.touched,
            Some((_, Added::Traced(..))) => e.text == e.old_text() && e.format == Format::default(),
            None => false,
        };
        if ending == Ending::Discard || is_unused {
            open.pdf.rollback();
            if e.added.is_some() {
                self.selected = None;
            }
            return;
        }
        let old = e.old_text();
        let is_font = e.format == Format { font: e.format.font.clone(), ..Format::default() };
        let quoted = format!("“{}”", e.text.trim().replace([BREAK, OUTER], " ").replace(COLUMN, " "));
        let (label, about) = match e.is_new() {
            false if old == e.text && is_font => ("Change font", quoted),
            false if old == e.text && e.format.sides.is_some() => ("Text width", quoted),
            true => ("Add text", quoted),
            false if old == e.text => ("Format text", quoted),
            false => ("Edit text", super::history::changed_words(&old, &e.text)),
        };
        if !open.pdf.commit_about(label, about) {
            return;
        }
        // Select the line again. It may have been taken apart or deleted.
        self.selected = None;
        if is_blank {
            return;
        }
        let old = Selection::Text { line: e.line, units: 0..1 };
        let page = e.page;
        let Some(scene) = self.scene(page) else { return };
        let mut found = e.quads(&e.scene.lines[e.line]).into_iter().filter_map(|q| scene.find_near(&old, &q));
        // What was typed is one element, however many lines it has.
        let sel = if e.flow.whole || e.rows().len() > 1 {
            let mut lines: Vec<usize> = found.flat_map(|s| scene.parts(&s)).map(|(line, _)| line).collect();
            lines.dedup();
            (!lines.is_empty()).then_some(Selection::Paragraph(lines))
        } else {
            found.next()
        };
        self.selected = sel.map(|sel| Selected { page, sel });
    }
}

/// Enter and Escape end typing, so the text field must not see them. But an open
/// menu is closed by Escape first.
fn ending_key(ui: &Ui, in_menu: bool) -> Option<Ending> {
    ui.input_mut(|i| {
        let enter = i.consume_key(Modifiers::NONE, Key::Enter);
        let escape = !in_menu && i.consume_key(Modifiers::NONE, Key::Escape);
        if enter { Some(Ending::Keep) } else { escape.then_some(Ending::Discard) }
    })
}

/// A key that moves the cursor in a way the text field does not know, and
/// whether it marks the text in between.
fn moving_key(ui: &Ui) -> Option<(Way, bool)> {
    // On a Mac, ⌘ with an arrow does the same as Home and End.
    const KEYS: [(Modifiers, Key, Way); 6] = [
        (Modifiers::COMMAND, Key::ArrowLeft, Way::LineStart),
        (Modifiers::COMMAND, Key::ArrowRight, Way::LineEnd),
        (Modifiers::NONE, Key::ArrowUp, Way::Up),
        (Modifiers::NONE, Key::ArrowDown, Way::Down),
        (Modifiers::NONE, Key::Home, Way::LineStart),
        (Modifiers::NONE, Key::End, Way::LineEnd),
    ];
    ui.input_mut(|i| {
        KEYS.into_iter().find_map(|(modifiers, key, way)| {
            let alone = i.consume_key(modifiers, key).then_some((way, false));
            alone.or_else(|| i.consume_key(modifiers | Modifiers::SHIFT, key).then_some((way, true)))
        })
    })
}

/// Turn Shift+Enter and the line ends of pasted text into line breaks that a
/// text field with a single line accepts. Returns whether Shift+Enter was pressed.
fn type_breaks(events: &mut [egui::Event]) -> bool {
    let mut pressed_enter = false;
    for event in events {
        match event {
            egui::Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if *modifiers == Modifiers::SHIFT => {
                *event = egui::Event::Text(BREAK.into());
                pressed_enter = true;
            }
            egui::Event::Paste(text) => {
                let lines = text.trim_end_matches(['\r', '\n']).replace("\r\n", "\n");
                *text = lines.replace(['\r', '\n'], BREAK.encode_utf8(&mut [0; 4]));
            }
            _ => {}
        }
    }
    pressed_enter
}

/// Screen position → points from the top left corner of a page drawn at `rect`.
pub(super) fn screen_to_view(rect: Rect, zoom: f32, pos: Pos2) -> Point {
    let v = (pos - rect.min) / zoom;
    (v.x as f64, v.y as f64)
}

/// Points from the top left corner of a page drawn at `rect` → screen position.
pub(super) fn view_to_screen(rect: Rect, zoom: f32, (x, y): Point) -> Pos2 {
    rect.min + vec2(x as f32, y as f32) * zoom
}

/// Screen position → page space, for a page drawn at `rect`.
pub(super) fn to_page(scene: &Scene, rect: Rect, zoom: f32, pos: Pos2) -> Option<Point> {
    Some(scene.page_box.to_view().invert()?.apply(screen_to_view(rect, zoom, pos)))
}

/// Page space → screen, for a page drawn at `rect`.
pub(super) fn to_screen(scene: &Scene, rect: Rect, zoom: f32) -> Affine {
    let zoom = Affine::scale(zoom as f64, zoom as f64);
    scene.page_box.to_view().then(&zoom).then(&Affine::translate(rect.min.x as f64, rect.min.y as f64))
}

/// Selection outline with its grips, in screen coordinates.
struct Handles {
    corners: [Pos2; 4],
    top: Pos2,
    knob: Pos2,
    /// Of the element itself. The corners can be those of a box around it.
    quad: Quad,
    is_text_box: bool,
    kind: Option<Kind>,
}

/// The handles of the selection, and page space → screen for its page.
struct SelectionHandles {
    handles: Handles,
    to_screen: Affine,
}

impl SelectionHandles {
    fn grab(&self, pos: Pos2) -> Option<Drag> {
        self.handles.grab(pos, &self.to_screen)
    }
}

/// Corners further away from their center.
pub(super) fn grown(corners: &[Pos2; 4], by: f32) -> [Pos2; 4] {
    let (right, up) = ((corners[1] - corners[0]).normalized() * by, (corners[3] - corners[0]).normalized() * by);
    [corners[0] - right - up, corners[1] + right - up, corners[2] + right + up, corners[3] - right + up]
}

impl Handles {
    fn new(quad: &Quad, text_box: Option<&Quad>, m: &Affine, kind: Option<Kind>) -> Self {
        let corners = text_box.unwrap_or(quad).map(|p| {
            let (x, y) = m.apply(p);
            Pos2::new(x as f32, y as f32)
        });
        let top = corners[2] + (corners[3] - corners[2]) / 2.0;
        let bottom = corners[0] + (corners[1] - corners[0]) / 2.0;
        let up = (top - bottom).normalized();
        let up = if up.length() > 0.5 { up } else { vec2(0.0, -1.0) };
        Self { corners, top, knob: top + up * KNOB_DISTANCE, quad: *quad, is_text_box: text_box.is_some(), kind }
    }

    /// Where a shape can be pulled, and which of its sides follow.
    fn grips(&self) -> Vec<(Pos2, (i8, i8))> {
        let c = &self.corners;
        let middle = |a: usize, b: usize| c[a] + (c[b] - c[a]) / 2.0;
        let ends = vec![(middle(0, 3), (-1, 0)), (middle(1, 2), (1, 0))];
        if self.kind == Some(Kind::Line) {
            return ends;
        }
        let mut out = vec![(c[0], (-1, -1)), (c[1], (1, -1)), (c[2], (1, 1)), (c[3], (-1, 1))];
        // Those in the middle need some space between the corners.
        if c[0].distance(c[3]) > 40.0 {
            out.extend(ends);
        }
        if c[0].distance(c[1]) > 40.0 {
            out.extend([(middle(0, 1), (0, -1)), (middle(3, 2), (0, 1))]);
        }
        out
    }

    fn cursor(&self, sides: (i8, i8)) -> CursorIcon {
        let along = (self.corners[1] - self.corners[0]).normalized() * sides.0 as f32;
        let up = (self.corners[3] - self.corners[0]).normalized() * sides.1 as f32;
        text_box::cursor_along(along + up)
    }

    fn grab(&self, p: Pos2, m: &Affine) -> Option<Drag> {
        let reach = KNOB + 4.0;
        if p.distance(self.knob) < reach + 2.0 {
            return Some(Drag::Rotate { center: quad_center(&self.quad), raw: 0.0, before: 0.0 });
        }
        if self.kind.is_some() {
            let grips = self.grips();
            let near = grips.iter().min_by(|a, b| p.distance(a.0).total_cmp(&p.distance(b.0)));
            if let Some((_, sides)) = near.filter(|(at, _)| p.distance(*at) < reach) {
                return Some(Drag::Stretch { quad: self.quad, sides: *sides, total: (0.0, 0.0) });
            }
            // Anything else is decided by what is under the mouse: a box must not
            // hide the text in it.
            return None;
        }
        match text_box::grip_near(&self.corners, p).filter(|_| self.is_text_box) {
            Some(Grip::Side(side)) => return Some(Drag::Width(side)),
            Some(Grip::Corner(i)) => {
                let anchor = self.quad[(i + 2) % 4];
                let by = text_box::doubling(&self.quad, i, m.det().abs().sqrt());
                return Some(Drag::Scale { anchor, corner: (anchor.0 + by.0, anchor.1 + by.1) });
            }
            None => {}
        }
        for i in 0..4 {
            if !self.is_text_box && p.distance(self.corners[i]) < reach {
                return Some(Drag::Scale { anchor: self.quad[(i + 2) % 4], corner: self.quad[i] });
            }
        }
        let at = m.invert()?.apply((p.x as f64, p.y as f64));
        quad_contains(&self.quad, at, 0.0).then_some(Drag::Move { total: (0.0, 0.0) })
    }

    fn paint(&self, ui: &Ui) {
        let line = Stroke::new(1.5, ACCENT);
        let p = ui.painter();
        let is_line = self.kind == Some(Kind::Line);
        let border = if is_line { grown(&self.corners, 3.0) } else { self.corners };
        let border_line = if is_line { Stroke::new(1.0, ACCENT.gamma_multiply(0.6)) } else { line };
        p.add(Shape::closed_line(border.to_vec(), border_line));
        p.line_segment([self.top, self.knob], line);
        p.circle(self.knob, KNOB, Color32::WHITE, line);
        if self.is_text_box {
            return text_box::paint_grips(ui, &self.corners);
        }
        let grips = if self.kind.is_some() { self.grips().into_iter().map(|g| g.0).collect() } else { self.corners.to_vec() };
        for c in grips {
            p.rect(
                Rect::from_center_size(c, Vec2::splat(8.0)),
                2,
                Color32::WHITE,
                line,
                egui::StrokeKind::Middle,
            );
        }
    }
}
