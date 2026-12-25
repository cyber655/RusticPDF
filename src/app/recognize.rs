//! Recognizing the text in scans, so that it can be found.
//!
//! A thread reads one page after the other while the app can be used. The text of
//! all pages is added at the end, as one change.

use super::App;
use super::sidebar::page_numbers;
use crate::edit;
use crate::ocr::{Line, Reader, Scan};
use crate::scene::Scene;
use anyhow::{Result, anyhow};
use eframe::egui::{self, Align2, Sense, vec2};
use lopdf::ObjectId;
use std::collections::{HashSet, VecDeque};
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
    failed: Option<anyhow::Error>,
    /// To the thread that reads. It ends when this is gone.
    scans: Sender<Scan>,
    /// What it has read.
    results: Receiver<Result<Vec<Line>>>,
}

/// A page that was read.
struct Page {
    id: ObjectId,
    version: u64,
    lines: Vec<Line>,
}

impl Recognition {
    fn is_reading(&self) -> bool {
        self.reading.is_some() || !self.waiting.is_empty()
    }

    /// The number of the page it is at.
    fn at(&self) -> usize {
        self.total - self.waiting.len()
    }
}

impl App {
    /// Read all pages that have no text yet.
    pub(super) fn recognize_text(&mut self) {
        self.finish_edits();
        let Some(open) = &self.open else { return };
        let waiting: VecDeque<ObjectId> = open.pdf.pages().iter().copied().collect();
        let reader = match Reader::load() {
            Ok(reader) => reader,
            Err(e) => return self.error(e),
        };
        let (scans, inbox) = channel::<Scan>();
        let (send, results) = channel();
        let (ctx, engine) = (self.ctx.clone(), self.engine.clone());
        std::thread::spawn(move || {
            for scan in inbox {
                // Nobody listens any more if it was canceled meanwhile.
                let _ = send.send(scan.read(&engine, &reader));
                ctx.request_repaint();
            }
        });
        let total = waiting.len();
        let (reading, done, failed) = (None, vec![], None);
        self.recognition = Some(Recognition { waiting, total, reading, done, failed, scans, results });
    }

    /// Take what was read, and go on with the next page.
    pub(super) fn update_recognition(&mut self) {
        let Some(mut work) = self.recognition.take() else { return };
        if let Some((id, version)) = work.reading {
            match work.results.try_recv() {
                Ok(Ok(lines)) => work.done.push(Page { id, version, lines }),
                Ok(Err(e)) => work.failed = Some(e.context(format!("Page {} could not be read", work.at()))),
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

    /// Look for the next page without text, and give it to the thread.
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
            let scan = match self.scenes.get(&id).filter(|(v, _)| *v == version) {
                Some((_, scene)) => Scan::of(&open.pdf, scene),
                None => Scan::of(&open.pdf, &Scene::build(&open.pdf, id, &self.engine.std_widths)),
            };
            if let Some(scan) = scan {
                // If the thread has ended, the missing result tells.
                let _ = work.scans.send(scan);
                work.reading = Some((id, version));
            }
        }
        if work.reading.is_none() && !work.waiting.is_empty() {
            self.ctx.request_repaint();
        }
    }

    /// Whether the user is in the middle of a change.
    fn is_changing(&self) -> bool {
        self.editor.is_some() || self.adjust.is_some() || self.handwriting.is_some() || self.form_editor.is_some()
    }

    fn add_recognized(&mut self, work: Recognition) {
        let Some(open) = &mut self.open else { return };
        let was_read = !work.done.is_empty();
        let pages: Vec<(ObjectId, Vec<Line>)> =
            work.done.into_iter().filter(|p| !p.lines.is_empty()).map(|p| (p.id, p.lines)).collect();
        if let Err(e) = edit::add_scanned_text(&mut open.pdf, &self.engine.std_widths, &pages) {
            open.pdf.rollback();
            self.error(e);
            return;
        }
        let ids: HashSet<ObjectId> = pages.iter().map(|(id, _)| *id).collect();
        let numbers = page_numbers(open.pdf.pages(), &ids);
        open.pdf.commit_about("Recognize text", numbers);
        match (work.failed, pages.len()) {
            (Some(e), _) => self.error(e),
            (None, 0) if was_read => self.notify("No text was found"),
            (None, 0) => self.notify("All pages already have text"),
            (None, 1) => self.confirm_success("Recognized the text of 1 page. Now it can be searched."),
            (None, n) => self.confirm_success(format!("Recognized the text of {n} pages. Now it can be searched.")),
        }
    }

    /// How far it is, in the corner of the pages. Only there meanwhile.
    pub(super) fn recognition_bar(&mut self) {
        let Some(work) = &self.recognition else { return };
        let is_reading = work.is_reading();
        let text = if is_reading {
            format!("Recognizing text: page {} of {}", work.at(), work.total)
        } else {
            "The recognized text is added when you finish editing".into()
        };
        let area = egui::Area::new(egui::Id::unique("recognition"))
            .order(egui::Order::Middle)
            .sense(Sense::click())
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(self.page_area().right_bottom() - vec2(16.0, 12.0));
        let mut cancel = false;
        area.show(&self.ctx.clone(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if is_reading {
                        ui.spinner();
                    }
                    ui.label(text);
                    ui.add_space(6.0);
                    cancel = ui.button("Cancel").clicked();
                });
            });
        });
        if cancel {
            self.recognition = None;
        }
    }
}
