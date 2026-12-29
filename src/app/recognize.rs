//! Recognizing the text in scans, so that it can be edited and found.
//!
//! A thread reads one page after the other while the app can be used. The text of
//! all pages is added at the end, as one change.

use super::sidebar::page_numbers;
use super::{App, theme};
use crate::document::Pdf;
use crate::edit::{self, Backdrop, Shown, TracedPage};
use crate::ocr::{Reader, Scan};
use crate::pdfium::Engine;
use crate::scene::Scene;
use crate::sysfont::SystemFonts;
use anyhow::{Context, Result, anyhow, ensure};
use eframe::egui::{self, Align, Align2, Color32, Key, Layout, PopupCloseBehavior, RichText, Sense, TextEdit, Ui, WidgetInfo, vec2};
use lopdf::ObjectId;
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

/// Looking for scans may take this long in each frame, so that the window stays responsive.
const BUDGET: Duration = Duration::from_millis(8);

pub(super) struct Recognition {
    /// Pages that nobody has looked at yet.
    waiting: VecDeque<ObjectId>,
    total: usize,
    /// The page that is being read, and its version.
    reading: Option<(ObjectId, u64)>,
    done: Vec<Page>,
    /// Whether there is real text on any of the pages already.
    had_text: bool,
    /// Whether the background of the scans is to go.
    removes_background: bool,
    failed: Option<anyhow::Error>,
    /// To the thread that reads. It ends when this is gone.
    scans: Sender<Job>,
    /// What it has read.
    results: Receiver<Result<TracedPage>>,
}

/// A page to read, and what has to be known to find out how its text looks.
struct Job {
    scan: Scan,
    /// Of the page, in points.
    size: (f64, f64),
    sharpness: f64,
    /// The background that is to go. `None` if it stays, or cannot be taken away.
    backdrop: Option<Backdrop>,
    /// Whether there is real text on the page already.
    has_text: bool,
}

impl Job {
    fn of(pdf: &Pdf, scene: &Scene, removes_background: bool) -> Option<Job> {
        let scan = Scan::of(pdf, scene)?;
        let backdrop = if removes_background { Backdrop::of(pdf, scene) } else { None };
        let (size, sharpness) = (scene.page_box.size(), edit::sharpness(pdf, scene, None));
        Some(Job { scan, size, sharpness, backdrop, has_text: !scene.lines.is_empty() })
    }

    fn run(self, engine: &Engine, reader: &Reader, fonts: &mut SystemFonts) -> Result<TracedPage> {
        let lines = self.scan.read(engine, reader)?;
        // The text may have been recognized before, when the background was to stay.
        if lines.is_empty() && !(self.has_text && self.backdrop.is_some()) {
            return Ok(TracedPage::default());
        }
        let shown = Shown::page(self.scan.page, self.size, self.sharpness, engine)?;
        let mut page = edit::trace_page(&shown, lines, self.backdrop, fonts);
        // Without any text, the page is only a picture.
        page.rest.take_if(|_| page.lines.is_empty() && !self.has_text);
        Ok(page)
    }
}

/// A page that was read.
struct Page {
    id: ObjectId,
    version: u64,
    text: TracedPage,
}

impl Recognition {
    fn is_reading(&self) -> bool {
        self.reading.is_some() || !self.waiting.is_empty()
    }

    /// The number of the page it is at, among those to read.
    fn at(&self) -> usize {
        self.total - self.waiting.len()
    }
}

/// Says which page could not be read, with its number in the document.
fn unreadable(pages: &[ObjectId], id: ObjectId) -> String {
    // It may have been deleted meanwhile.
    let page = if pages.contains(&id) { page_numbers(pages, &HashSet::from([id])) } else { "A page".into() };
    format!("{page} could not be read")
}

/// The page indexes for "2-6", or for several of these with commas in between. There
/// is always a minus, also for a single page.
fn page_indexes(typed: &str, count: usize) -> Result<BTreeSet<usize>> {
    let typed = typed.replace('–', "-").split('-').map(str::trim).collect::<Vec<_>>().join("-");
    let mut out = BTreeSet::new();
    for part in typed.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|p| !p.is_empty()) {
        let numbers = part.split_once('-').and_then(|(from, to)| Some((from.parse::<usize>().ok()?, to.parse::<usize>().ok()?)));
        let (from, to) = numbers.with_context(|| format!("Type the pages with a minus, such as 1-{count}"))?;
        let pages = from.min(to)..=from.max(to);
        ensure!(*pages.start() >= 1 && *pages.end() <= count, "This file only has the pages 1-{count}");
        out.extend(pages.map(|n| n - 1));
    }
    ensure!(!out.is_empty(), "Type the pages with a minus, such as 1-{count}");
    Ok(out)
}

impl App {
    /// The button for scans, and the choice of pages below it.
    pub(super) fn scan_button(&mut self, ui: &mut Ui, with_name: bool) {
        let is_ready = self.recognition.is_none();
        let button = if with_name {
            ui.add_enabled(is_ready, theme::quiet((theme::sketch(theme::Sketch::Scan), "OCR")))
        } else {
            theme::sketch_button(ui, is_ready, theme::Sketch::Scan, "OCR")
        };
        let button = button.on_hover_text("Turn scanned pages into text that can be edited");
        if button.clicked() {
            self.finish_edits();
            // Several pages that are selected in the list are most likely meant. A single
            // one is just where the user is.
            let selected = &self.sidebar.selected;
            let open = self.open.as_ref().filter(|_| selected.len() > 1);
            let numbers = open.map(|o| page_numbers(o.pdf.pages(), selected)).unwrap_or_default();
            let numbers = numbers.trim_start_matches(|c: char| !c.is_ascii_digit()).split(", ").filter(|n| !n.is_empty());
            let with_minus = |n: &str| if n.contains('–') { n.replace('–', "-") } else { format!("{n}-{n}") };
            self.pages_to_scan = numbers.map(with_minus).collect::<Vec<_>>().join(", ");
        }
        let popup = theme::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        popup.show(|ui| self.scan_menu(ui));
    }

    fn scan_menu(&mut self, ui: &mut Ui) {
        let Some(open) = &self.open else { return };
        let pages = open.pdf.pages();
        let current = self.current_index().min(pages.len() - 1);
        let mut chosen = None;
        let mut wrong = None;
        let mut removes_background = self.removes_background;
        // From here to the end, unless something else is typed.
        let rest = format!("{}-{}", current + 1, pages.len());
        ui.set_width(236.0);
        ui.weak("Background of the scan");
        ui.add_space(2.0);
        if let Some(i) = theme::segments(ui, &["Keep", "Remove"], Some(usize::from(removes_background))) {
            removes_background = i == 1;
        }
        if removes_background {
            // Without the wide gaps that menus make to fill the line.
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.weak("White paper, and large scans get smaller. Pictures, stamps and unclear text stay.");
            });
        }
        ui.separator();
        ui.weak("Turn scans into text");
        ui.add_space(2.0);
        if ui.button(format!("This page ({})", current + 1)).clicked() {
            chosen = Some(vec![pages[current]]);
        }
        if ui.button(format!("All pages ({})", pages.len())).clicked() {
            chosen = Some(pages.to_vec());
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add_space(9.0);
            ui.label("Pages");
            let field = TextEdit::singleline(&mut self.pages_to_scan).hint_text(rest.clone());
            let field = ui.add(field.desired_width(96.0).margin(vec2(8.0, 5.0)));
            field.widget_info(|| {
                let mut info = WidgetInfo::text_edit(true, "", &self.pages_to_scan, &rest);
                info.label = Some("Pages to scan".into());
                info
            });
            let typed = if self.pages_to_scan.trim().is_empty() { &rest } else { &self.pages_to_scan };
            let is_entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if theme::primary(ui, "Start").clicked() || is_entered {
                match page_indexes(typed, pages.len()) {
                    Ok(indexes) => chosen = Some(indexes.into_iter().map(|i| pages[i]).collect()),
                    Err(e) => {
                        wrong = Some(e);
                        field.request_focus();
                    }
                }
            }
        });
        self.removes_background = removes_background;
        if let Some(e) = wrong {
            self.error(e);
        }
        if let Some(pages) = chosen {
            ui.close();
            self.recognize_text(pages, removes_background);
        }
    }

    pub(super) fn recognize_all(&mut self) {
        let pages = self.open.as_ref().map(|o| o.pdf.pages().to_vec());
        // The menu does not tell what happens to the background, so nothing does.
        self.recognize_text(pages.unwrap_or_default(), false);
    }

    /// Read everything on some pages that is not real text yet.
    fn recognize_text(&mut self, pages: Vec<ObjectId>, removes_background: bool) {
        self.finish_edits();
        let waiting = VecDeque::from(pages);
        let reader = match self.reader() {
            Ok(reader) => reader,
            Err(e) => return self.error(e),
        };
        let (scans, inbox) = channel::<Job>();
        let (send, results) = channel();
        let (ctx, engine) = (self.ctx.clone(), self.engine.clone());
        std::thread::spawn(move || {
            // Those of the document cannot be used here.
            let mut fonts = SystemFonts::default();
            for job in inbox {
                // Nobody listens any more if it was canceled meanwhile.
                let _ = send.send(job.run(&engine, &reader, &mut fonts));
                ctx.request_repaint();
            }
        });
        let total = waiting.len();
        let (reading, done, had_text, failed) = (None, vec![], false, None);
        self.recognition = Some(Recognition { waiting, total, reading, done, had_text, removes_background, failed, scans, results });
    }

    fn reader(&self) -> Result<Reader> {
        let reader = Reader::load()?;
        if !self.settings.reads_twice {
            return Ok(reader);
        }
        reader.reading_again_below(1.0 - f32::from(self.settings.uncertainty) / 100.0)
    }

    /// Take what was read, and go on with the next page.
    pub(super) fn update_recognition(&mut self) {
        let Some(mut work) = self.recognition.take() else { return };
        if let Some((id, version)) = work.reading {
            match work.results.try_recv() {
                Ok(Ok(text)) => work.done.push(Page { id, version, text }),
                Ok(Err(e)) => {
                    let pages = self.open.as_ref().map_or(&[][..], |o| o.pdf.pages());
                    work.failed = Some(e.context(unreadable(pages, id)));
                }
                Err(TryRecvError::Empty) => {
                    self.recognition = Some(work);
                    return;
                }
                Err(TryRecvError::Disconnected) => return self.error(anyhow!("Recognizing the text was interrupted")),
            }
            work.reading = None;
        }
        self.start_reading(&mut work);
        // Text that is being typed is a change of its own, so that has to end first.
        if work.is_reading() || self.is_changing() {
            self.recognition = Some(work);
        } else {
            self.add_recognized(work);
        }
    }

    /// Look for the next page that may show text in pictures, and give it to the thread.
    fn start_reading(&self, work: &mut Recognition) {
        let Some(open) = &self.open else { return };
        if work.waiting.is_empty() && !self.is_changing() {
            // What has changed since then, such as a turned page, is read again.
            let is_current = |p: &Page| open.pdf.version(p.id) == p.version && open.pdf.pages().contains(&p.id);
            let (current, changed): (Vec<_>, Vec<_>) = std::mem::take(&mut work.done).into_iter().partition(is_current);
            work.done = current;
            work.waiting.extend(changed.iter().map(|p| p.id));
        }
        let start = Instant::now();
        while work.reading.is_none()
            && start.elapsed() < BUDGET
            && let Some(id) = work.waiting.pop_front()
        {
            // It may have been deleted.
            if !open.pdf.pages().contains(&id) {
                continue;
            }
            let version = open.pdf.version(id);
            let scene = match self.scenes.get(&id).filter(|(v, _)| *v == version) {
                Some((_, scene)) => scene.clone(),
                None => Rc::new(Scene::build(&open.pdf, id, &self.engine.std_widths)),
            };
            work.had_text |= !scene.lines.is_empty();
            if let Some(job) = Job::of(&open.pdf, &scene, work.removes_background) {
                // If the thread has ended, the missing result tells.
                let _ = work.scans.send(job);
                work.reading = Some((id, version));
            }
        }
        if work.reading.is_none() && !work.waiting.is_empty() {
            self.ctx.request_repaint();
        }
    }

    /// Whether the user is in the middle of a change.
    pub(super) fn is_changing(&self) -> bool {
        self.editor.is_some() || self.adjust.is_some() || self.handwriting.is_some() || self.form_editor.is_some()
    }

    fn add_recognized(&mut self, work: Recognition) {
        let Some(open) = &mut self.open else { return };
        let was_read = !work.done.is_empty();
        let has_text = |p: &Page| !p.text.lines.is_empty() || !p.text.unsure.is_empty() || p.text.rest.is_some();
        let pages: Vec<(ObjectId, TracedPage)> = work.done.into_iter().filter(has_text).map(|p| (p.id, p.text)).collect();
        if let Err(e) = edit::add_traced(&mut open.pdf, &self.engine.std_widths, &pages) {
            open.pdf.rollback();
            self.error(e);
            return;
        }
        let ids: HashSet<ObjectId> = pages.iter().map(|(id, _)| *id).collect();
        let numbers = page_numbers(open.pdf.pages(), &ids);
        open.pdf.commit_about("Recognize text", numbers);
        // What was selected may have been the scan.
        self.selected = None;
        let lines = pages.iter().map(|(_, p)| p.lines.len()).sum::<usize>();
        let unsure = pages.iter().map(|(_, p)| p.unsure.len()).sum::<usize>();
        let kept = if work.removes_background { pages.iter().filter(|(_, p)| p.rest.is_none()).count() } else { 0 };
        let background = match kept {
            0 => String::new(),
            _ if pages.len() == 1 => " The background had to stay.".into(),
            1 => " The background of 1 page had to stay.".into(),
            n => format!(" The background of {n} pages had to stay."),
        };
        let read = if pages.len() == 1 { "the text of 1 page".into() } else { format!("the text of {} pages", pages.len()) };
        match work.failed {
            Some(e) => self.error(e),
            None if pages.is_empty() && was_read && work.had_text => self.suggest_turning("No more text was found"),
            None if pages.is_empty() && was_read => self.suggest_turning("No text was found"),
            None if pages.is_empty() && work.total == 1 => self.notify("This page already has text"),
            None if pages.is_empty() => self.notify("These pages already have text"),
            None if lines + unsure == 0 => self.confirm_success("Removed the background of the scan"),
            None if lines == 0 => self.notify(format!("Recognized {read}. It is too unclear to be edited, but can be searched.{background}")),
            None if unsure == 0 => self.confirm_success(format!("Recognized {read}. Now it can be edited.{background}")),
            None => {
                let unsure = match unsure {
                    1 => "1 unclear line stays as it was".into(),
                    n => format!("{n} unclear lines stay as they were"),
                };
                self.confirm_success(format!("Recognized {read}. Now it can be edited, but {unsure}.{background}"));
            }
        }
    }

    /// Tells that nothing was found, and what may help. The direction of a few words, or
    /// of several texts in different ones, is not always recognized.
    fn suggest_turning(&mut self, found: &str) {
        self.notify(format!("{found}. If there is text that is not upright, rotate the page with a right-click and try again."));
        // It takes longer to read than others.
        if let Some(message) = &mut self.message {
            message.until += 4.0;
        }
    }

    /// How far it is, where the messages are and looking like them. Only there meanwhile.
    pub(super) fn recognition_bar(&mut self) {
        let Some(work) = &self.recognition else { return };
        let is_reading = work.is_reading();
        let text = if is_reading {
            format!("Recognizing text: page {} of {}", work.at(), work.total)
        } else {
            "The recognized text is added when you finish editing".into()
        };
        if self.progress_bar("recognition", &text, is_reading, 0.0) {
            self.recognition = None;
        }
    }

    /// Tells how far something is that takes longer, `above` the place for messages.
    /// Returns true if it was canceled.
    pub(super) fn progress_bar(&self, name: &str, text: &str, is_working: bool, above: f32) -> bool {
        let area = egui::Area::new(egui::Id::unique(name))
            .order(egui::Order::Middle)
            .sense(Sense::click())
            .anchor(Align2::CENTER_BOTTOM, [0.0, -self.above_message() - above]);
        let mut cancel = false;
        area.show(&self.ctx.clone(), |ui| {
            theme::toast(theme::palette(ui).toast).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if is_working {
                        ui.add(egui::Spinner::new().size(18.0).color(Color32::WHITE));
                    }
                    ui.label(RichText::new(text).color(Color32::WHITE));
                    ui.add_space(6.0);
                    let button = egui::Button::new(RichText::new("Cancel").color(Color32::WHITE));
                    cancel = ui.add(button.fill(Color32::from_white_alpha(36))).clicked();
                });
            });
        });
        cancel
    }
}

#[cfg(test)]
mod tests {
    use super::{page_indexes, unreadable};

    #[test]
    fn an_unreadable_page_has_its_number_in_the_document() {
        let pages: Vec<lopdf::ObjectId> = (1..=9).map(|n| (n, 0)).collect();
        assert_eq!(unreadable(&pages, (5, 0)), "Page 5 could not be read");
        assert_eq!(unreadable(&pages, (12, 0)), "A page could not be read");
    }

    #[test]
    fn pages_to_scan_can_be_typed() {
        let pages = |typed: &str| page_indexes(typed, 9).ok().map(|p| p.into_iter().collect::<Vec<_>>());
        assert_eq!(pages("2-4"), Some(vec![1, 2, 3]));
        assert_eq!(pages("9-9"), Some(vec![8]));
        assert_eq!(pages("5-5, 2 – 3"), Some(vec![1, 2, 4]));
        assert_eq!(pages("9-8"), Some(vec![7, 8]));
        for wrong in ["", " , ", "5", "1-3, 5", "8-", "-3", "0-2", "3-10", "two", "1-2-3"] {
            assert_eq!(pages(wrong), None, "{wrong}");
        }
    }
}
