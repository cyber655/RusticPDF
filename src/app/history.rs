//! The list of all changes. A click goes back (or forward) to that point.

use super::theme::{self, icons};
use super::App;
use crate::flow::is_break;
use crate::scene::{Scene, Selection};
use crate::shape::Shape;
use eframe::egui::{
    self, Align2, Color32, FontId, PopupCloseBehavior, Pos2, Sense, Ui, WidgetInfo, Role, text::LayoutJob,
    text::TextWrapping, vec2,
};

const WIDTH: f32 = 340.0;
const ROW: f32 = 46.0;

/// What a change was made to, for the second line of an entry.
pub fn subject(scene: &Scene, sel: &Selection) -> String {
    match sel {
        Selection::Picture(_) => "Picture".into(),
        Selection::Drawing(all) => Shape::of(scene, all).map_or("Shape", |s| s.name()).into(),
        Selection::Group(group) => {
            let count = |n: usize, one: &str| match n {
                0 => None,
                1 => Some(format!("1 {one}")),
                n => Some(format!("{n} {one}s")),
            };
            let text = (!group.text.is_empty()).then(|| quoted(scene, sel));
            let all = [count(group.pictures.len(), "picture"), count(group.drawings.len(), "shape"), text];
            all.into_iter().flatten().collect::<Vec<_>>().join(", ")
        }
        Selection::Text { .. } | Selection::Paragraph(_) => quoted(scene, sel),
    }
}

fn quoted(scene: &Scene, sel: &Selection) -> String {
    let parts = scene.parts(sel);
    let text: Vec<String> = parts.into_iter().map(|(l, units)| scene.text(l, units).trim().to_string()).collect();
    format!("“{}”", text.join(" "))
}

/// The words that differ between two versions of a line.
pub fn changed_words(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split_whitespace().collect(), new.split_whitespace().collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let rest = a.len().min(b.len()) - start;
    let end = a.iter().rev().zip(b.iter().rev()).take(rest).take_while(|(x, y)| x == y).count();
    let (gone, added) = (a[start..a.len() - end].join(" "), b[start..b.len() - end].join(" "));
    match (gone.is_empty(), added.is_empty()) {
        (true, true) if old.matches(is_break).count() != new.matches(is_break).count() => "New line".into(),
        (true, true) => "Spaces".into(),
        (true, false) => format!("+ {added}"),
        (false, true) => format!("− {gone}"),
        (false, false) => format!("{gone} → {added}"),
    }
}

/// Date and time of day to the second, in the time zone of the computer.
fn clock(time: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time).format("%d.%m.%Y  %H:%M:%S").to_string()
}

struct Row {
    title: String,
    about: String,
    time: String,
    note: String,
}

impl App {
    pub(super) fn history_button(&mut self, ui: &mut Ui, with_name: bool) {
        let button = if with_name {
            ui.add(theme::quiet((theme::icon(icons::HISTORY), "History")))
        } else {
            theme::icon_button(ui, true, icons::HISTORY, "History")
        };
        let button = button.on_hover_text("All changes since the file was opened");
        if button.clicked() {
            // Text that is still being typed belongs in the list.
            self.finish_edits();
        }
        let popup = theme::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        popup.show(|ui| self.history_list(ui, button.clicked()));
    }

    /// `opened`: the list appears in this frame.
    fn history_list(&mut self, ui: &mut Ui, opened: bool) {
        let Some(open) = &self.open else { return };
        let saved = open.pdf.saved_position().filter(|_| !open.is_new);
        let now = open.pdf.history_position();
        let note = |i: usize, page: Option<usize>| {
            let page = page.map(|p| format!("Page {}", p + 1));
            let parts = [page, (saved == Some(i)).then(|| "saved".to_string())];
            parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
        };
        let mut rows = vec![if open.pdf.history_is_cut() {
            Row { title: "Older changes".into(), about: "They can no longer be undone".into(), time: String::new(), note: note(0, None) }
        } else {
            let title = if open.is_new { "Created" } else { "Opened" };
            Row { title: title.into(), about: open.name(), time: clock(open.opened), note: note(0, None) }
        }];
        rows.extend(open.pdf.history().enumerate().map(|(i, c)| Row {
            title: c.label.clone(),
            about: c.about.clone(),
            time: c.time.map(clock).unwrap_or_default(),
            note: note(i + 1, c.page),
        }));

        ui.set_width(WIDTH);
        ui.spacing_mut().item_spacing.y = 2.0;
        let mut go_to = None;
        let area = egui::ScrollArea::vertical().max_height(ROW * 10.0).auto_shrink([false, true]);
        area.show(ui, |ui| {
            // The latest change comes first.
            for (i, row) in rows.iter().enumerate().rev() {
                let r = history_row(ui, row, i, now);
                if opened && i == now {
                    r.scroll_to_me_animation(Some(egui::Align::Center), egui::style::ScrollAnimation::none());
                }
                if r.clicked() {
                    go_to = Some(i);
                }
            }
        });
        if let Some(i) = go_to {
            self.go_to_change(i);
        }
    }

    /// Undo or redo until exactly the first `position` changes are in effect.
    pub fn go_to_change(&mut self, position: usize) {
        self.finish_edits();
        let Some(open) = &mut self.open else { return };
        let before = open.pdf.history_position();
        while open.pdf.history_position() > position && open.pdf.undo().is_some() {}
        while open.pdf.history_position() < position && open.pdf.redo().is_some() {}
        if open.pdf.history_position() == before {
            return;
        }
        // Show where something changed: the entry clicked on, or the first one undone.
        let shown = if position > before { position.checked_sub(1) } else { Some(position) };
        let page = shown.and_then(|i| open.pdf.history().nth(i)).and_then(|c| c.touched_page());
        let page = page.filter(|p| open.pdf.pages().contains(p));
        self.selected = None;
        self.forget_lost_pages();
        self.message = None;
        if let Some(p) = page
            && self.page_rect(p).is_none()
        {
            self.canvas.go_to = Some(p);
        }
    }
}

fn history_row(ui: &mut Ui, row: &Row, i: usize, now: usize) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    r.widget_info(|| {
        let text = format!("{} {}", row.title, row.about);
        let mut info = WidgetInfo::selected(Role::Button, true, i == now, text);
        info.current_text_value = Some(row.time.clone());
        info
    });
    if !ui.is_rect_visible(rect) {
        return r;
    }
    let (visuals, palette) = (ui.visuals(), theme::palette(ui));
    if i == now {
        ui.painter().rect_filled(rect, 7, palette.primary);
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 7, visuals.widgets.hovered.weak_bg_fill);
    }
    // Changes that are undone at the moment are faded.
    let (strong, weak) = match i {
        _ if i == now => (palette.on_primary, palette.on_primary.gamma_multiply(0.75)),
        _ if i > now => (visuals.weak_text_color(), visuals.weak_text_color().gamma_multiply(0.7)),
        _ => (visuals.strong_text_color(), visuals.weak_text_color()),
    };
    let inner = rect.shrink2(vec2(10.0, 6.0));
    let painter = ui.painter();
    let small = FontId::proportional(12.0);
    let time = painter.text(inner.right_top(), Align2::RIGHT_TOP, &row.time, small.clone(), weak);
    let note_at = Pos2::new(inner.right(), inner.top() + 18.0);
    let note = painter.text(note_at, Align2::RIGHT_TOP, &row.note, small, weak);
    let line = |y: f32, text: &str, font: FontId, color: Color32, width: f32| {
        let mut job = LayoutJob::simple_singleline(text.into(), font, color);
        job.wrap = TextWrapping::truncate_at_width(width);
        painter.galley(Pos2::new(inner.left(), y), painter.layout_job(job), color);
    };
    line(inner.top(), &row.title, theme::medium(13.5), strong, time.left() - inner.left() - 8.0);
    line(inner.top() + 18.0, &row.about, FontId::proportional(12.0), weak, note.left() - inner.left() - 8.0);
    r
}

#[cfg(test)]
mod tests {
    use super::changed_words;

    #[test]
    fn only_the_changed_words_are_listed() {
        assert_eq!(changed_words("The quick brown fox", "The quick red fox"), "brown → red");
        assert_eq!(changed_words("a a a", "a a"), "− a");
        assert_eq!(changed_words("one two", "one big two"), "+ big");
        assert_eq!(changed_words("one", ""), "− one");
        assert_eq!(changed_words("", "one"), "+ one");
        assert_eq!(changed_words("a  b", "a b"), "Spaces");
        assert_eq!(changed_words("report", "repo"), "report → repo");
    }
}
