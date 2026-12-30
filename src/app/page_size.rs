//! The sizes for a new page: the entries of the menus, and the window that asks
//! for any other size.

use super::toolbar_number::mark_all;
use super::{App, theme};
use crate::document::PageSize;
use eframe::egui::{self, Align, Key, Layout, Margin, TextEdit, Ui, WidgetInfo};
use lopdf::ObjectId;
use std::ops::RangeInclusive;

/// How long the side of a page can be, in points. Many programs show nothing
/// larger. Both numbers are short in every unit.
const POSSIBLE: RangeInclusive<f64> = 7.2..=14400.0;

/// What can be chosen for a new page.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SizeEntry {
    Size(PageSize),
    /// Opens the window for the width and height.
    Custom,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Unit {
    Millimeter,
    Inch,
    Point,
}

const UNITS: [Unit; 3] = [Unit::Millimeter, Unit::Inch, Unit::Point];

impl Unit {
    fn name(self) -> &'static str {
        match self {
            Unit::Millimeter => "mm",
            Unit::Inch => "in",
            Unit::Point => "pt",
        }
    }

    fn in_points(self) -> f64 {
        match self {
            Unit::Millimeter => 72.0 / 25.4,
            Unit::Inch => 72.0,
            Unit::Point => 1.0,
        }
    }

    /// The unit somebody most likely uses who has a page of this size, in points.
    /// Those in inches usually have whole or half ones.
    fn of_page((width, height): (f64, f64)) -> Self {
        let is_even = |side: f64| side % (Unit::Inch.in_points() / 2.0) == 0.0;
        if is_even(width) && is_even(height) { Unit::Inch } else { Unit::Millimeter }
    }

    fn show(self, points: f64) -> String {
        rounded(points / self.in_points()).to_string()
    }

    /// The points for a typed length, if a page can have that.
    fn read(self, typed: &str) -> Option<f64> {
        let number: f64 = typed.trim().replace(',', ".").parse().ok()?;
        let points = rounded(number * self.in_points());
        POSSIBLE.contains(&points).then_some(points)
    }
}

fn rounded(number: f64) -> f64 {
    (number * 100.0).round() / 100.0
}

/// The window for the width and height of a new page.
pub(super) struct SizeWindow {
    after: ObjectId,
    unit: Unit,
    /// As typed.
    width: String,
    height: String,
    wants_focus: bool,
}

enum Answer {
    Cancel,
    /// Width and height in points.
    Add(f64, f64),
}

impl App {
    /// Ask for the size of a new page. The one of the page before is filled in.
    pub(super) fn ask_for_page_size(&mut self, after: ObjectId) {
        // Or typing would go on behind the window.
        self.finish_edits();
        let Some(open) = &self.open else { return };
        let size = open.pdf.page_box(after).size();
        let unit = Unit::of_page(size);
        let (width, height) = (unit.show(size.0), unit.show(size.1));
        self.size_window = Some(SizeWindow { after, unit, width, height, wants_focus: true });
    }

    pub(super) fn page_size_window(&mut self) {
        // One question at a time.
        if self.confirm.is_some() || self.about.is_some() || self.password_window.is_some() {
            return;
        }
        let Some(window) = &mut self.size_window else { return };
        let after = window.after;
        let modal = egui::Modal::new(egui::Id::unique("page-size")).frame(theme::dialog(&self.ctx));
        let modal = modal.show(&self.ctx, |ui| {
            ui.set_width(280.0);
            window.show(ui)
        });
        let answer = if modal.should_close() { Some(Answer::Cancel) } else { modal.inner };
        let Some(answer) = answer else { return };
        self.size_window = None;
        if let Answer::Add(width, height) = answer {
            self.add_page(after, PageSize::Points(width, height));
        }
    }
}

impl SizeWindow {
    fn show(&mut self, ui: &mut Ui) -> Option<Answer> {
        ui.heading("Size of the new page");
        ui.add_space(8.0);
        let mut is_entered = false;
        ui.columns_const(|[left, right]| {
            is_entered |= labeled_field(left, "Width", &mut self.width, &mut self.wants_focus);
            is_entered |= labeled_field(right, "Height", &mut self.height, &mut false);
        });
        let chosen = UNITS.iter().position(|unit| *unit == self.unit);
        if let Some(i) = theme::segments(ui, &UNITS.map(Unit::name), chosen) {
            self.change_unit(UNITS[i]);
        }
        let [least, most] = [POSSIBLE.start(), POSSIBLE.end()].map(|points| self.unit.show(*points));
        ui.weak(format!("Each from {least} to {most} {}", self.unit.name()));
        ui.add_space(14.0);

        let size = self.unit.read(&self.width).zip(self.unit.read(&self.height));
        let mut answer = None;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let is_clicked = ui.add_enabled_ui(size.is_some(), |ui| theme::primary(ui, "Add page").clicked()).inner;
                if let Some((width, height)) = size.filter(|_| is_clicked || is_entered) {
                    answer = Some(Answer::Add(width, height));
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(Answer::Cancel);
                }
            });
        });
        // Enter takes the focus away, but there is something to correct.
        self.wants_focus |= is_entered && size.is_none();
        answer
    }

    /// The page stays as large as it is.
    fn change_unit(&mut self, unit: Unit) {
        for text in [&mut self.width, &mut self.height] {
            if let Some(points) = self.unit.read(text) {
                *text = unit.show(points);
            }
        }
        self.unit = unit;
    }
}

/// A field with its name above. Returns true once Enter was pressed in it.
pub(super) fn labeled_field(ui: &mut Ui, name: &str, text: &mut String, wants_focus: &mut bool) -> bool {
    ui.weak(name);
    let edit = TextEdit::singleline(text).id_salt(name).desired_width(f32::INFINITY).margin(Margin::symmetric(9, 6));
    let r = ui.add(edit);
    r.widget_info(|| {
        let mut info = WidgetInfo::text_edit(true, "", &*text, "");
        info.label = Some(name.into());
        info
    });
    if std::mem::take(wants_focus) {
        r.request_focus();
    }
    // What is typed replaces the old text, unless a click has put the cursor somewhere.
    if r.gained_focus() && !ui.input(|i| i.pointer.any_down()) {
        mark_all(ui, r.id, text);
    }
    if r.has_focus() {
        theme::paint_focus(ui, r.rect);
    }
    r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

/// The entries of a menu for the size of a new page. Returns the one clicked.
pub(super) fn size_entries(ui: &mut Ui) -> Option<SizeEntry> {
    let mut chosen = None;
    if ui.button("Same size as this page").clicked() {
        chosen = Some(SizeEntry::Size(PageSize::Same));
    }
    ui.separator();
    for (name, size) in PageSize::PAPER {
        if ui.button(name).clicked() {
            chosen = Some(SizeEntry::Size(size));
        }
    }
    ui.separator();
    if ui.button("Custom size…").clicked() {
        chosen = Some(SizeEntry::Custom);
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::Unit;

    #[test]
    fn typed_lengths_are_read_in_their_unit() {
        assert_eq!(Unit::Millimeter.read("210"), Some(595.28));
        assert_eq!(Unit::Millimeter.read(" 90,5 "), Some(256.54));
        assert_eq!(Unit::Inch.read("8.5"), Some(612.0));
        assert_eq!(Unit::Point.read("1920"), Some(1920.0));
        for wrong in ["", "0", "-20", "abc", "1.2.3", "inf", "NaN"] {
            assert_eq!(Unit::Millimeter.read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_limits_are_possible_in_every_unit() {
        for (unit, least, most) in [(Unit::Millimeter, "2.54", "5080"), (Unit::Inch, "0.1", "200"), (Unit::Point, "7.2", "14400")] {
            assert_eq!((unit.show(7.2), unit.show(14400.0)), (least.into(), most.into()));
            assert_eq!((unit.read(least), unit.read(most)), (Some(7.2), Some(14400.0)));
        }
    }

    #[test]
    fn the_unit_fits_the_page() {
        assert_eq!(Unit::of_page((595.28, 841.89)), Unit::Millimeter);
        assert_eq!(Unit::of_page((612.0, 792.0)), Unit::Inch);
        assert_eq!((Unit::Millimeter.show(595.28), Unit::Inch.show(612.0)), ("210".into(), "8.5".into()));
    }
}
