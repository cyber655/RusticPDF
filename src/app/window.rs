//! Opens the window where it was closed, unless that place is no longer good.
//!
//! Places are in the unit in which the system arranges its screens: points on
//! a Mac, pixels elsewhere.

use super::App;
use eframe::egui::{Rect, Vec2, ViewportCommand, pos2, vec2};
use egui_winit::winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize};
use egui_winit::winit::monitor::MonitorHandle;
use egui_winit::winit::window::Window;
use std::sync::Arc;

pub const MIN_SIZE: Vec2 = vec2(825.0, 480.0);
/// The part at the top by which a window can be dragged.
const TITLE_BAR: f32 = 24.0;
/// How much of the window and its title bar has to be on the screens.
const VISIBLE: f32 = 0.5;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Screen {
    pub area: Rect,
    pub scale: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WindowPlace {
    /// Of the content, in points.
    pub size: Vec2,
    /// The size is the one from before that. Never set on a Mac, where such a
    /// window is just a large one.
    pub maximized: bool,
    /// The window with its frame, and its screen. Wayland does not tell.
    pub spot: Option<(Rect, Screen)>,
}

impl WindowPlace {
    /// Whether the window can go there again: its screen is still the same,
    /// and it does not stick out too far.
    pub fn fits(&self, screens: &[Screen]) -> bool {
        let Some((window, screen)) = self.spot else {
            let has_room = |s: &Screen| (s.area.size() / s.scale).min(self.size) == self.size;
            return screens.iter().any(has_room);
        };
        let is_visible = |part: Rect| {
            let visible: f32 = screens.iter().map(|s| s.area.intersect(part).area()).sum();
            visible > 0.0 && visible >= part.area() * VISIBLE
        };
        let title_bar = Rect::from_min_size(window.min, vec2(window.width(), TITLE_BAR));
        screens.contains(&screen) && is_visible(window) && is_visible(title_bar)
    }

    pub(super) fn to_text(self) -> String {
        let mut numbers = vec![self.size.x, self.size.y, f32::from(u8::from(self.maximized))];
        if let Some((window, screen)) = self.spot {
            for r in [window, screen.area] {
                numbers.extend([r.min.x, r.min.y, r.width(), r.height()]);
            }
            numbers.push(screen.scale);
        }
        numbers.iter().map(f32::to_string).collect::<Vec<_>>().join(" ")
    }

    pub(super) fn from_text(text: &str) -> Option<Self> {
        let numbers: Vec<f32> = text.split_whitespace().map(str::parse::<f32>).collect::<Result<_, _>>().ok()?;
        if !numbers.iter().all(|n| n.is_finite()) {
            return None;
        }
        let rect = |x, y, width, height| Rect::from_min_size(pos2(x, y), vec2(width, height));
        let (width, height, maximized, spot) = match numbers[..] {
            [w, h, m] => (w, h, m, None),
            [w, h, m, x, y, outer_w, outer_h, screen_x, screen_y, screen_w, screen_h, scale] => {
                let screen = Screen { area: rect(screen_x, screen_y, screen_w, screen_h), scale };
                (w, h, m, Some((rect(x, y, outer_w, outer_h), screen)))
            }
            _ => return None,
        };
        Some(Self { size: vec2(width, height).max(MIN_SIZE), maximized: maximized != 0.0, spot })
    }

    /// `None` if the window is on no screen, or has no size while it is hidden.
    fn of(window: &Window, maximized: bool) -> Option<Self> {
        let scale = window.scale_factor() as f32;
        let to_vec = |s: PhysicalSize<u32>| vec2(s.width as f32, s.height as f32);
        let size = to_vec(window.inner_size()) / scale;
        if size.min_elem() < 1.0 {
            return None;
        }
        let spot = match window.outer_position() {
            Ok(at) => {
                let frame = Rect::from_min_size(pos2(at.x as f32, at.y as f32), to_vec(window.outer_size()));
                Some((frame / unit(scale), screen(&window.current_monitor()?)))
            }
            Err(_) => None,
        };
        Some(Self { size, maximized, spot })
    }
}

/// How many pixels one unit has in which the system arranges its screens.
fn unit(scale: f32) -> f32 {
    if cfg!(target_os = "macos") { scale } else { 1.0 }
}

fn screen(monitor: &MonitorHandle) -> Screen {
    let (at, size, scale) = (monitor.position(), monitor.size(), monitor.scale_factor() as f32);
    let pixels = Rect::from_min_size(pos2(at.x as f32, at.y as f32), vec2(size.width as f32, size.height as f32));
    Screen { area: pixels / unit(scale), scale }
}

fn screens(window: &Window) -> Vec<Screen> {
    let mut screens = Vec::new();
    for s in window.available_monitors().map(|m| screen(&m)) {
        // Screens that show the same count once.
        if !screens.contains(&s) {
            screens.push(s);
        }
    }
    screens
}

/// Only for macOS and Windows, while the window is still hidden.
fn put(window: &Window, place: WindowPlace) {
    let go = || match place.spot {
        Some((at, _)) if cfg!(target_os = "macos") => {
            window.set_outer_position(LogicalPosition::new(at.min.x, at.min.y));
        }
        Some((at, _)) => window.set_outer_position(PhysicalPosition::new(at.min.x, at.min.y)),
        None => {}
    };
    // Windows needs the right screen first to get the size right, and macOS
    // moves the top edge when the size changes.
    go();
    // winit does not know that the title bar belongs to the content there.
    #[cfg(windows)]
    let surplus = super::window_frame::surplus_height(window);
    #[cfg(not(windows))]
    let surplus = 0.0;
    let _ = window.request_inner_size(LogicalSize::new(place.size.x, place.size.y - surplus));
    go();
    if place.maximized {
        egui_winit::set_maximized(window, true);
    }
}

impl App {
    /// Call this before the window is shown. It stays as it is if its last
    /// place is unknown or no longer good.
    pub fn place_window(&mut self, window: Arc<Window>) {
        #[cfg(windows)]
        super::window_frame::install(&window, &self.ctx);
        if let Some(place) = self.settings.window.filter(|p| p.fits(&screens(&window))) {
            if cfg!(target_os = "linux") {
                // Linux desktops ignore most of this for hidden windows, so
                // these wait until the window is shown.
                self.ctx.send_viewport_cmd(ViewportCommand::InnerSize(place.size));
                if let Some((at, _)) = place.spot {
                    let at = at.min / window.scale_factor() as f32;
                    self.ctx.send_viewport_cmd(ViewportCommand::OuterPosition(at));
                }
                if place.maximized {
                    self.ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
                }
            } else {
                put(&window, place);
            }
        }
        self.window = Some(window);
    }

    /// Notes where the window is. A window that fills the screen keeps the
    /// place it had before.
    pub(super) fn remember_window(&mut self) {
        let Some(window) = &self.window else { return };
        // In the first frame, it may still be on its way to its place.
        let is_placed = self.ctx.cumulative_frame_nr() > 0;
        if !is_placed || window.fullscreen().is_some() || window.is_minimized() == Some(true) {
            return;
        }
        let maximized = !cfg!(target_os = "macos") && window.is_maximized();
        match &mut self.settings.window {
            Some(before) if maximized => before.maximized = true,
            place => *place = WindowPlace::of(window, maximized).or(*place),
        }
    }

    pub(super) fn save_window(&mut self) {
        self.remember_window();
        self.settings.save_window();
    }
}
