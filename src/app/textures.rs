//! Page images: drawn in the background, kept until something newer arrives.

use crate::document::Pdf;
use crate::pdfium::{Engine, Image, View};
use eframe::egui::emath::GuiRounding as _;
use eframe::egui::{self, ColorImage, Context, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use lopdf::ObjectId;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Thumb,
    Page,
    /// Only the visible part, at full resolution, when zoomed in far.
    Detail,
}

struct Tex {
    version: u64,
    view: View,
    handle: TextureHandle,
}

struct Done {
    page: ObjectId,
    kind: Kind,
    version: u64,
    view: View,
    image: Option<Image>,
}

/// The images of one file.
pub struct Textures {
    engine: Engine,
    tex: HashMap<(ObjectId, Kind), Tex>,
    running: HashSet<(ObjectId, Kind)>,
    /// Pages that could not be drawn, so they are not retried forever.
    failed: HashSet<(ObjectId, Kind, u64)>,
    /// Recently used single-page PDFs.
    bytes: Vec<(ObjectId, u64, Arc<Vec<u8>>)>,
    last_detail: HashMap<ObjectId, View>,
    send: Sender<Done>,
    receive: Receiver<Done>,
}

/// Longest side of a full-page image. Beyond that only the visible part is drawn.
const MAX_PAGE_PX: f32 = 2600.0;
const MAX_RUNNING: usize = 4;

fn full(size: Vec2) -> View {
    let size = size.max(Vec2::splat(1.0)).round();
    View { page_px: size.into(), origin: [0.0; 2], size: [size.x as u32, size.y as u32] }
}

/// By how much the image of a full page has to be smaller than wanted, 1 if not at all.
fn page_factor(ctx: &Context, wanted: Vec2) -> f32 {
    let gpu_limit = ctx.input(|i| i.max_texture_side) as f32;
    (MAX_PAGE_PX.min(gpu_limit) / wanted.max_elem()).min(1.0)
}

impl Textures {
    pub fn new(engine: Engine) -> Self {
        let (send, receive) = channel();
        Self {
            engine,
            tex: HashMap::new(),
            running: HashSet::new(),
            failed: HashSet::new(),
            bytes: vec![],
            last_detail: HashMap::new(),
            send,
            receive,
        }
    }

    /// Pick up finished images.
    pub fn poll(&mut self, ctx: &Context) {
        while let Ok(d) = self.receive.try_recv() {
            self.running.remove(&(d.page, d.kind));
            let Some(img) = d.image else {
                self.failed.insert((d.page, d.kind, d.version));
                continue;
            };
            let size = img.size.map(|v| v as usize);
            let image = ColorImage::from_rgba_unmultiplied(size, &img.rgba);
            let options = TextureOptions::LINEAR;
            match self.tex.get_mut(&(d.page, d.kind)) {
                Some(t) => {
                    t.handle.set(image, options);
                    (t.version, t.view) = (d.version, d.view);
                }
                None => {
                    let handle = ctx.load_texture("page", image, options);
                    self.tex.insert((d.page, d.kind), Tex { version: d.version, view: d.view, handle });
                }
            }
        }
    }

    pub fn is_idle(&self) -> bool {
        self.running.is_empty()
    }

    fn request(&mut self, ctx: &Context, pdf: &Pdf, page: ObjectId, kind: Kind, view: View) {
        let version = pdf.version(page);
        let key = (page, kind);
        let current = self.tex.get(&key).is_some_and(|t| t.version == version && t.view == view);
        if current || self.running.contains(&key) || self.failed.contains(&(page, kind, version)) {
            return;
        }
        // Thumbnails wait, so that scrolling the page itself stays quick.
        let limit = if kind == Kind::Thumb { MAX_RUNNING / 2 } else { MAX_RUNNING };
        if self.running.len() >= limit {
            ctx.request_repaint_after_secs(0.05);
            return;
        }
        let known = self.bytes.iter().position(|b| (b.0, b.1) == (page, version));
        let entry = match known {
            Some(i) => self.bytes.remove(i),
            None => {
                self.bytes.retain(|b| b.0 != page);
                (page, version, Arc::new(pdf.single_page(page)))
            }
        };
        let bytes = entry.2.clone();
        self.bytes.push(entry);
        if self.bytes.len() > 6 {
            self.bytes.remove(0);
        }
        self.running.insert(key);
        let (send, ctx) = (self.send.clone(), ctx.clone());
        self.engine.spawn(move |p| {
            let image = p.render(&bytes, 0, view).ok();
            // Nobody listens any more if the file was closed meanwhile.
            let _ = send.send(Done { page, kind, version, view, image });
            ctx.request_repaint();
        });
    }

    fn draw(&self, ui: &egui::Ui, page: ObjectId, kind: Kind, rect: Rect) -> bool {
        let Some(t) = self.tex.get(&(page, kind)) else { return false };
        let [width, height] = t.view.page_px;
        let is_wide = |w: f32, h: f32| w > 1.02 * h;
        if is_wide(width, height) && is_wide(rect.height(), rect.width()) || is_wide(height, width) && is_wide(rect.width(), rect.height()) {
            // From before the page was turned.
            return false;
        }
        let k = ui.ctx().pixels_per_point();
        let (corner, scale) = if t.view.page_px == full(rect.size() * k).page_px {
            // Pixel by pixel: between the pixels of the screen, it would get blurry.
            (rect.min.round_to_pixels(k), Vec2::splat(1.0 / k))
        } else {
            // Place the image where it belongs even if the zoom has changed since.
            (rect.min, rect.size() / Vec2::from(t.view.page_px))
        };
        let min = corner + Vec2::from(t.view.origin) * scale;
        let size = Vec2::new(t.view.size[0] as f32, t.view.size[1] as f32) * scale;
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        ui.painter().image(t.handle.id(), Rect::from_min_size(min, size), uv, egui::Color32::WHITE);
        true
    }

    pub fn thumb(&mut self, ui: &egui::Ui, pdf: &Pdf, page: ObjectId, rect: Rect) {
        let view = full(rect.size() * ui.ctx().pixels_per_point());
        self.request(ui.ctx(), pdf, page, Kind::Thumb, view);
        self.draw(ui, page, Kind::Thumb, rect);
    }

    pub fn page(&mut self, ui: &egui::Ui, pdf: &Pdf, page: ObjectId, rect: Rect) {
        let ctx = ui.ctx().clone();
        let wanted = rect.size() * ctx.pixels_per_point();
        let factor = page_factor(&ctx, wanted);
        self.request(&ctx, pdf, page, Kind::Page, full(wanted * factor));
        if !self.draw(ui, page, Kind::Page, rect) {
            self.draw(ui, page, Kind::Thumb, rect);
        }
        if factor == 1.0 {
            self.tex.remove(&(page, Kind::Detail));
            return;
        }

        let visible = rect.intersect(ui.clip_rect());
        if !visible.is_positive() {
            return;
        }
        let k = ctx.pixels_per_point();
        let gpu_limit = ctx.input(|i| i.max_texture_side) as f32;
        let origin = ((visible.min - rect.min) * k).floor();
        let size = (visible.size() * k).ceil().min(Vec2::splat(gpu_limit));
        let view = View {
            page_px: wanted.round().into(),
            origin: origin.into(),
            size: [size.x.max(1.0) as u32, size.y.max(1.0) as u32],
        };
        // Wait until scrolling has stopped.
        if self.last_detail.insert(page, view) == Some(view) {
            self.request(&ctx, pdf, page, Kind::Detail, view);
        } else {
            ctx.request_repaint();
        }
        let version = |k| self.tex.get(&(page, k)).map(|t| t.version);
        let same_zoom =
            self.tex.get(&(page, Kind::Detail)).is_some_and(|t| t.view.page_px == view.page_px);
        if same_zoom && version(Kind::Detail) >= version(Kind::Page) {
            self.draw(ui, page, Kind::Detail, rect);
        }
    }

    /// Draw a page that may soon come into view. One at a time and only while
    /// nothing else is being drawn, so that the visible pages never wait for long.
    pub fn prepare(&mut self, ctx: &Context, pdf: &Pdf, page: ObjectId, size: Vec2) {
        if self.is_idle() {
            let wanted = size * ctx.pixels_per_point();
            self.request(ctx, pdf, page, Kind::Page, full(wanted * page_factor(ctx, wanted)));
        }
    }

    /// Free images of pages that are far away.
    pub fn retain(&mut self, near_page: &HashSet<ObjectId>, near_thumb: &HashSet<ObjectId>) {
        self.tex.retain(|(page, kind), _| match kind {
            Kind::Thumb => near_thumb.contains(page) || near_page.contains(page),
            _ => near_page.contains(page),
        });
        self.last_detail.retain(|p, _| near_page.contains(p));
    }
}
