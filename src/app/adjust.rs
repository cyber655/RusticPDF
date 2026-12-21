//! Moving, turning, scaling and recoloring with a live preview. A drag or a
//! slider movement becomes a single undo step.

use super::{App, Selected};
use crate::edit;
use crate::geom::{Affine, Quad, quad_center};
use crate::scene::{Scene, Selection};
use std::rc::Rc;

pub struct Adjust {
    /// The page as it was before the change.
    scene: Rc<Scene>,
    sel: Selection,
    /// Total change so far, in page space.
    pub m: Affine,
    color: Option<[f32; 3]>,
    label: &'static str,
    /// Keep collecting key presses until this time (seconds).
    pub hold_until: Option<f64>,
}

/// Where the selected element is right now, including an unfinished change.
#[derive(Clone, Copy)]
pub struct Placement {
    pub quad: Quad,
    pub center: (f64, f64),
    /// Clockwise as seen on screen, in (-180, 180].
    pub angle: f64,
    /// Font size for text; width for pictures.
    pub size: f64,
    pub height: f64,
}

fn normalize_angle(a: f64) -> f64 {
    let a = 180.0 - (180.0 - a).rem_euclid(360.0);
    // Hide float noise such as 11.999999.
    (a * 1e4).round() / 1e4 + 0.0
}

impl App {
    /// The page the selection refers to. During a change that is the page as it
    /// was before: the preview may have other lines, or fewer.
    pub fn selection_scene(&mut self) -> Option<Rc<Scene>> {
        let selected = self.selected.clone()?;
        let scene = match &self.adjust {
            Some(a) => a.scene.clone(),
            None => self.scene(selected.page)?,
        };
        scene.is_valid(&selected.sel).then_some(scene)
    }

    /// Color chosen in the current change, not yet part of the selection's page.
    pub fn pending_color(&self) -> Option<[f32; 3]> {
        self.adjust.as_ref()?.color
    }

    pub fn placement(&mut self) -> Option<Placement> {
        if self.editor.is_some() {
            // The line on the page no longer matches the selection.
            return None;
        }
        let selected = self.selected.clone()?;
        let scene = self.selection_scene()?;
        let m = self.adjust.as_ref().map_or(Affine::IDENTITY, |a| a.m);
        let quad = scene.quad(&selected.sel).map(|p| m.apply(p));
        let len = |a: usize, b: usize| (quad[a].0 - quad[b].0).hypot(quad[a].1 - quad[b].1);
        let turn = normalize_angle(m.angle_deg());
        let size = match &selected.sel {
            Selection::Text { line, .. } => scene.lines[*line].size * m.det().abs().sqrt(),
            Selection::Picture(_) => len(0, 1),
        };
        Some(Placement {
            quad,
            center: quad_center(&quad),
            angle: normalize_angle(-(scene.angle(&selected.sel) + turn)),
            size,
            height: len(1, 2),
        })
    }

    fn adjust(&mut self, label: &'static str, change: impl FnOnce(&mut Adjust)) {
        // One kind of change per undo step.
        if self.adjust.as_ref().is_some_and(|a| a.label != label) {
            self.finish_adjust();
        }
        if self.adjust.is_none() {
            let Some(selected) = self.selected.clone() else { return };
            let Some(scene) = self.scene(selected.page) else { return };
            self.adjust = Some(Adjust {
                scene,
                sel: selected.sel,
                m: Affine::IDENTITY,
                color: None,
                label,
                hold_until: None,
            });
        }
        let Some(a) = &mut self.adjust else { return };
        change(a);
        let Some(open) = &mut self.open else { return };
        self.ctx.request_repaint();
        open.pdf.rollback();
        let result = match (&a.sel, a.color) {
            (Selection::Text { line, units }, Some(c)) => {
                edit::set_color(&mut open.pdf, &a.scene, *line, units, c)
            }
            (sel, _) if a.m != Affine::IDENTITY => edit::transform(&mut open.pdf, &a.scene, sel, &a.m),
            _ => Ok(()),
        };
        if let Err(e) = result {
            open.pdf.rollback();
            self.adjust = None;
            self.error(e);
        }
    }

    /// Add a page-space transform to the current change.
    pub fn apply(&mut self, label: &'static str, m: Affine) {
        self.adjust(label, |a| a.m = a.m.then(&m));
    }

    /// Set the total transform since the drag started.
    pub fn apply_total(&mut self, label: &'static str, m: Affine) {
        self.adjust(label, |a| a.m = m);
    }

    /// Turn around the center; positive is clockwise on screen.
    pub fn rotate_by(&mut self, degrees: f64) {
        if let Some(p) = self.placement() {
            self.apply("Rotate", Affine::rotate_deg(-degrees).around(p.center));
        }
    }

    pub fn set_color(&mut self, color: [f32; 3]) {
        self.adjust("Change color", |a| a.color = Some(color));
    }

    pub fn finish_adjust(&mut self) {
        let Some(a) = self.adjust.take() else { return };
        let Some(open) = &mut self.open else { return };
        if !open.pdf.commit(a.label) {
            return;
        }
        let quad = a.scene.quad(&a.sel).map(|p| a.m.apply(p));
        let page = a.scene.page;
        // Follow the element into the rebuilt page.
        self.selected = self
            .scene(page)
            .and_then(|s| s.find_near(&a.sel, &quad))
            .map(|sel| Selected { page, sel });
    }

    /// Finish a change as soon as neither the mouse nor the keyboard is still
    /// working on it.
    pub fn settle_adjust(&mut self, ctx: &eframe::egui::Context) {
        let Some(a) = &self.adjust else { return };
        let (down, now) = ctx.input(|i| (i.pointer.any_down(), i.time));
        if down {
            return;
        }
        match a.hold_until {
            Some(t) if now < t => {
                ctx.request_repaint_after_secs((t - now) as f32 + 0.01);
            }
            _ => self.finish_adjust(),
        }
    }
}
