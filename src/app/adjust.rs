//! Moving, turning, scaling and recoloring with a live preview. A drag or a
//! slider movement becomes a single undo step.

use super::{App, Selected, history, new_pages_hint};
use crate::edit::{self, Spaced};
use crate::flow;
use crate::geom::{Affine, Point, Quad, quad_center, quad_of};
use crate::room::Room;
use crate::scene::{Bounds, Rgb, Scene, Selection};
use crate::shape::{Shape, Style};
use std::rc::Rc;

pub struct Adjust {
    /// The page as it was before the change.
    scene: Rc<Scene>,
    sel: Selection,
    /// Total change so far, in page space.
    pub m: Affine,
    color: Option<Rgb>,
    /// For lines, boxes and other shapes.
    style: Style,
    /// New line spacing, and what makes way for it.
    spacing: Option<(f64, Option<Room>)>,
    spaced: Spaced,
    label: &'static str,
    /// Keep collecting key presses until this time (seconds).
    pub hold_until: Option<f64>,
}

/// Where the selected element is right now, including an unfinished change.
#[derive(Clone, Copy)]
pub struct Placement {
    pub quad: Quad,
    pub center: Point,
    /// Clockwise as seen on screen, in (-180, 180].
    pub angle: f64,
    /// Font size for text; width for pictures.
    pub size: f64,
    pub height: f64,
}

pub fn normalize_angle(a: f64) -> f64 {
    let a = 180.0 - (180.0 - a).rem_euclid(360.0);
    // Hide float noise such as 11.999999.
    (a * 1e4).round() / 1e4 + 0.0
}

impl Adjust {
    /// How much larger the gaps between the lines are than before.
    fn factor(&self) -> f64 {
        self.spacing.as_ref().map_or(1.0, |(factor, _)| *factor)
    }
}

/// Where lines are after a change of the gaps between them.
fn spread_quads(scene: &Scene, lines: &[usize], factor: f64) -> Vec<Quad> {
    let frame = &scene.lines[lines[0]].frame;
    let ups = flow::spread(scene, lines, factor);
    let quad = |(line, up): (&usize, f64)| {
        let (dx, dy) = frame.apply_vec((0.0, up));
        let units = 0..scene.lines[*line].units.len();
        scene.quad(&Selection::Text { line: *line, units }).map(|(x, y)| (x + dx, y + dy))
    };
    lines.iter().zip(ups).map(quad).collect()
}

/// The box around some quads, in the direction of a line.
pub fn around(frame: &Affine, quads: &[Quad]) -> Quad {
    let inverse = frame.invert().unwrap_or(Affine::IDENTITY);
    let mut b = Bounds::EMPTY;
    quads.iter().for_each(|q| b.add(&q.map(|p| inverse.apply(p))));
    quad_of(frame, b.x0, b.y0, b.x1, b.y1)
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
    pub fn pending_color(&self) -> Option<Rgb> {
        self.adjust.as_ref()?.color
    }

    pub fn placement(&mut self) -> Option<Placement> {
        if let Some(e) = &self.editor {
            // The line on the page no longer matches the selection.
            return Some(e.placement());
        }
        if let Some(shape) = self.shape() {
            return Some(Placement {
                quad: shape.quad(),
                center: quad_center(&shape.quad()),
                angle: normalize_angle(self.selection_scene()?.page_box.rotate as f64 - shape.frame.angle_deg()),
                size: shape.width,
                height: shape.height,
            });
        }
        let selected = self.selected.clone()?;
        let scene = self.selection_scene()?;
        let m = self.adjust.as_ref().map_or(Affine::IDENTITY, |a| a.m);
        let factor = self.adjust.as_ref().map_or(1.0, Adjust::factor);
        let quad = match &selected.sel {
            Selection::Paragraph(lines) if factor != 1.0 => {
                around(&scene.lines[lines[0]].frame, &spread_quads(&scene, lines, factor))
            }
            sel => scene.quad(sel).map(|p| m.apply(p)),
        };
        let len = |a: usize, b: usize| (quad[a].0 - quad[b].0).hypot(quad[a].1 - quad[b].1);
        let turn = normalize_angle(m.angle_deg());
        let size = match &selected.sel {
            Selection::Picture(_) | Selection::Drawing(_) | Selection::Group(_) => len(0, 1),
            text => scene.lines[crate::flow::sample(&scene, &scene.parts(text))?.0].size * m.det().abs().sqrt(),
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
                style: Style::default(),
                spacing: None,
                spaced: Spaced::default(),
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
            (Selection::Paragraph(lines), _) if let Some((factor, room)) = &a.spacing => {
                let room = room.as_ref().filter(|_| self.settings.make_room);
                edit::set_spacing(&mut open.pdf, &a.scene, lines, *factor, room).map(|s| a.spaced = s)
            }
            (Selection::Text { .. } | Selection::Paragraph(_), Some(c)) => {
                edit::set_color(&mut open.pdf, &a.scene, &a.sel, c)
            }
            (Selection::Drawing(all), _) if a.m != Affine::IDENTITY || a.style != Style::default() => {
                edit::reshape(&mut open.pdf, &a.scene, all, &a.m, &a.style)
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
        if let Some(e) = &mut self.editor {
            e.format.transform = e.format.transform.then(&m);
            return;
        }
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

    pub fn set_color(&mut self, color: Rgb) {
        if let Some(e) = &mut self.editor {
            e.set_color(color);
            return;
        }
        self.adjust("Change color", |a| a.color = Some(color));
    }

    /// The selected line, box or other shape as it is now.
    pub fn shape(&mut self) -> Option<Shape> {
        let Selection::Drawing(all) = self.selected.as_ref()?.sel.clone() else { return None };
        let shape = Shape::of(&*self.selection_scene()?, &all)?;
        let Some(a) = &self.adjust else { return Some(shape) };
        let mut shape = shape.changed(&a.m, a.style.thickness);
        shape.fill = shape.fill.map(|c| a.style.fill.unwrap_or(c));
        shape.stroke = shape.stroke.map(|c| a.style.stroke.unwrap_or(c));
        Some(shape)
    }

    pub fn set_style(&mut self, label: &'static str, change: impl FnOnce(&mut Style)) {
        self.adjust(label, |a| change(&mut a.style));
    }

    /// Line spacing of the selected lines, including an unfinished change.
    pub fn line_spacing(&mut self) -> Option<f64> {
        if let Some(e) = &self.editor {
            return e.line_spacing();
        }
        let scene = self.selection_scene()?;
        let Selection::Paragraph(lines) = &self.selected.as_ref()?.sel else { return None };
        Some(flow::spacing(&scene, lines)? * self.adjust.as_ref().map_or(1.0, Adjust::factor))
    }

    pub fn set_line_spacing(&mut self, spacing: f64) {
        let Some(now) = self.line_spacing() else { return };
        if let Some(e) = &mut self.editor {
            e.format.spacing *= spacing / now;
            return;
        }
        let label = "Line spacing";
        // Look for room only once, before anything has moved.
        let mut room = None;
        if self.adjust.as_ref().is_none_or(|a| a.label != label) {
            self.finish_adjust();
            let Some(Selected { page, sel: Selection::Paragraph(lines) }) = self.selected.clone() else { return };
            let Some(scene) = self.scene(page) else { return };
            room = self.room_below(&scene, &lines);
        }
        self.adjust(label, |a| {
            let factor = a.factor() * spacing / now;
            let room = a.spacing.take().map_or(room, |(_, room)| room);
            a.spacing = Some((factor, room));
        });
    }

    pub fn finish_adjust(&mut self) {
        let Some(a) = self.adjust.take() else { return };
        let Some(open) = &mut self.open else { return };
        let mut about = history::subject(&a.scene, &a.sel);
        if a.label == "Rotate" {
            let turned = (normalize_angle(-a.m.angle_deg()) * 100.0).round() / 100.0;
            about = format!("{turned:+}° · {about}").replace('-', "−");
        }
        if let (Selection::Paragraph(lines), Some(_)) = (&a.sel, &a.spacing) {
            let spacing = flow::spacing(&a.scene, lines).unwrap_or(1.0) * a.factor();
            about = format!("{} · {about}", (spacing * 100.0).round() / 100.0);
        }
        if !open.pdf.commit_about(a.label, about) {
            return;
        }
        let page = a.scene.page;
        if a.spaced.new_pages > 0 {
            self.notify(new_pages_hint(a.spaced.new_pages));
        } else if a.spaced.leaves_box {
            self.notify("The box or table around this text does not grow with it");
        }
        // Follow the element into the rebuilt page.
        self.selected = self
            .scene(page)
            .and_then(|s| match &a.sel {
                Selection::Paragraph(lines) if a.spacing.is_some() => {
                    // Some of the lines may be on the next page now.
                    let quads = spread_quads(&a.scene, lines, a.factor());
                    let find = |(line, quad): (&usize, Quad)| {
                        s.find_near(&Selection::Text { line: *line, units: 0..1 }, &quad)
                    };
                    let found = lines.iter().zip(quads).filter_map(find);
                    let mut lines: Vec<usize> = found.flat_map(|f| s.parts(&f)).map(|(line, _)| line).collect();
                    lines.dedup();
                    (!lines.is_empty()).then_some(Selection::Paragraph(lines))
                }
                _ => s.follow(&a.scene, &a.sel, &a.m),
            })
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
