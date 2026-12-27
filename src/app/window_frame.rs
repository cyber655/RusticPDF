//! The tabs in the title bar of Windows. The window keeps the frame of the system, but
//! the content also covers the title bar. Windows is told which part of it is the
//! handle and which ones are the buttons, and does the rest: moving, changing the
//! size, the menu of the window, and the layouts to choose from over "Maximize".
//!
//! The window belongs to winit, which knows nothing about this. So its messages come
//! to [`on_message`] first.

use super::App;
use super::tabs::WINDOWS_BUTTON;
use super::theme;
use eframe::egui::{self, Color32, Context, Id, LayerId, Order, Painter, Rect, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use egui_winit::winit::dpi::PhysicalPosition;
use egui_winit::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use egui_winit::winit::window::Window;
use std::cell::Cell;
use std::ptr::null_mut;
use std::sync::{Arc, Weak};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
};
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent};
use windows_sys::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA,
    SHAppBarMessage,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GWL_EXSTYLE, GWL_STYLE, GWLP_WNDPROC, GetWindowLongPtrW, GetWindowLongW,
    GetWindowRect, HTCAPTION, HTCLIENT, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, HTTOP, IsIconic, IsZoomed,
    NCCALCSIZE_PARAMS, PostMessageW, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SM_CXPADDEDBORDER,
    SM_CYSIZEFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW,
    SetWindowPos, WM_DPICHANGED, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP,
    WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_SYSCOMMAND, WNDPROC,
};

/// The red of other windows, with a white cross on it.
const CLOSE: Color32 = Color32::from_rgb(196, 43, 28);
/// Width and height of the signs on the buttons.
const SIGN: f32 = 10.0;

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Minimize,
    /// Or back to the size before that.
    Maximize,
    Close,
}

const BUTTONS: [Button; 3] = [Button::Minimize, Button::Maximize, Button::Close];

/// Where the parts of the title bar are, in pixels of the content.
#[derive(Clone, Copy, Default)]
struct TitleBar {
    height: i32,
    /// From here to the buttons, the window can be dragged.
    handle: i32,
    /// The left edge of the first button, and the width of each.
    buttons: i32,
    button: i32,
}

struct Frame {
    /// What winit does with the messages.
    winit: WNDPROC,
    window: Weak<Window>,
    ctx: Context,
    title_bar: Cell<TitleBar>,
    hovered: Cell<Option<Button>>,
    pressed: Cell<Option<Button>>,
}

thread_local! {
    /// Never freed, because messages may come until the very end.
    static FRAME: Cell<Option<&'static Frame>> = const { Cell::new(None) };
}

fn handle_of(window: &Window) -> Option<HWND> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
        _ => None,
    }
}

/// Takes the title bar for the content. For the only window of the app, on its thread.
pub(super) fn install(window: &Arc<Window>, ctx: &Context) {
    let Some(hwnd) = handle_of(window) else { return };
    // SAFETY: the window exists, and this only reads.
    let winit = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
    if winit == 0 {
        return;
    }
    let frame = Frame {
        // SAFETY: this is how Windows gives out the function of a window.
        winit: unsafe { std::mem::transmute::<isize, WNDPROC>(winit) },
        window: Arc::downgrade(window),
        ctx: ctx.clone(),
        title_bar: Cell::default(),
        hovered: Cell::new(None),
        pressed: Cell::new(None),
    };
    FRAME.set(Some(Box::leak(Box::new(frame))));
    // SAFETY: the function has the right type and passes everything on that it does not
    // know. The second call makes Windows ask for the size of the content again.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, on_message as *const () as isize);
        let only_frame = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, only_frame);
    }
}

/// How much higher the content gets than winit was asked for, in points.
pub(super) fn surplus_height(window: &Window) -> f32 {
    handle_of(window).map_or(0.0, |hwnd| surplus(hwnd) as f32 / window.scale_factor() as f32)
}

unsafe extern "system" fn on_message(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(frame) = FRAME.get() else {
        // SAFETY: the message is passed on as it came.
        return unsafe { DefWindowProcW(hwnd, message, w, l) };
    };
    // SAFETY: the same.
    let pass_on = || unsafe { CallWindowProcW(frame.winit, hwnd, message, w, l) };
    match message {
        WM_NCCALCSIZE if w != 0 && !is_minimized(hwnd) => {
            // The first of them is the window, and becomes the content.
            let area = l as *mut NCCALCSIZE_PARAMS as *mut RECT;
            // SAFETY: with this `w`, `l` points to these parameters.
            let top = unsafe { (*area).top };
            let result = pass_on();
            // The frame stays at the other sides, where the size is changed.
            // SAFETY: as above, and nobody else uses them now.
            unsafe { fit_content(hwnd, &mut *area, top) };
            result
        }
        WM_NCHITTEST => match pass_on() {
            hit if hit == HTCLIENT as LRESULT => frame.part_at(hwnd, l) as LRESULT,
            hit => hit,
        },
        WM_NCMOUSEMOVE => {
            frame.hover(hwnd, button(w));
            pass_on()
        }
        WM_NCMOUSELEAVE => {
            frame.pressed.set(None);
            frame.hover(hwnd, None);
            pass_on()
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK | WM_NCRBUTTONDOWN => {
            // For egui, nothing was clicked. Menus have to close anyway.
            egui::Popup::close_all(&frame.ctx);
            frame.ctx.request_repaint();
            if message == WM_NCRBUTTONDOWN || button(w).is_none() {
                return pass_on();
            }
            // Windows would draw a button of its own.
            frame.pressed.set(button(w));
            0
        }
        WM_NCLBUTTONUP => {
            let pressed = frame.pressed.take();
            let Some(released) = button(w) else { return pass_on() };
            frame.ctx.request_repaint();
            if pressed == Some(released) {
                click(hwnd, released, l);
            }
            0
        }
        WM_NCRBUTTONUP if w == HTCAPTION as WPARAM || button(w).is_some() => {
            if let Some(window) = frame.window.upgrade() {
                let at = place_in_content(hwnd, l);
                window.show_window_menu(PhysicalPosition::new(at.x, at.y));
            }
            0
        }
        WM_DPICHANGED => {
            let before = size(hwnd);
            let result = pass_on();
            let (width, height) = size(hwnd);
            // winit has set a new size, unless the scale is still the same.
            if (width, height) != before {
                let only_size = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
                // SAFETY: the window exists.
                unsafe { SetWindowPos(hwnd, null_mut(), 0, 0, width, height - surplus(hwnd), only_size) };
            }
            result
        }
        _ => pass_on(),
    }
}

impl Frame {
    /// What is at this place of the content, in the words of Windows.
    fn part_at(&self, hwnd: HWND, l: LPARAM) -> u32 {
        let (at, bar) = (place_in_content(hwnd, l), self.title_bar.get());
        let is_in_bar = at.y < bar.height;
        if is_in_bar && at.x >= bar.buttons {
            return match (at.x - bar.buttons) / bar.button.max(1) {
                0 => HTMINBUTTON,
                1 => HTMAXBUTTON,
                _ => HTCLOSE,
            };
        }
        if at.y < edge_height(hwnd) && !is_maximized(hwnd) {
            HTTOP
        } else if is_in_bar && at.x >= bar.handle {
            HTCAPTION
        } else {
            HTCLIENT
        }
    }

    fn hover(&self, hwnd: HWND, button: Option<Button>) {
        if self.hovered.replace(button) == button {
            return;
        }
        self.ctx.request_repaint();
        if button.is_some() {
            // Otherwise nobody tells when the pointer leaves the title bar.
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: the size is the one of the parameters.
            unsafe { TrackMouseEvent(&mut track) };
        }
    }
}

/// The button that Windows means in a message about the title bar.
fn button(w: WPARAM) -> Option<Button> {
    match w as u32 {
        HTMINBUTTON => Some(Button::Minimize),
        HTMAXBUTTON => Some(Button::Maximize),
        HTCLOSE => Some(Button::Close),
        _ => None,
    }
}

/// Does the same as the entry in the menu of the window.
fn click(hwnd: HWND, button: Button, l: LPARAM) {
    let command = match button {
        Button::Minimize => SC_MINIMIZE,
        Button::Maximize if is_maximized(hwnd) => SC_RESTORE,
        Button::Maximize => SC_MAXIMIZE,
        Button::Close => SC_CLOSE,
    };
    // SAFETY: the window exists.
    unsafe { PostMessageW(hwnd, WM_SYSCOMMAND, command as WPARAM, l) };
}

/// Lets the content begin at the top of the window.
fn fit_content(hwnd: HWND, content: &mut RECT, top: i32) {
    content.top = top;
    if is_maximized(hwnd) {
        // Such a window is larger than the screen by its edges.
        content.top += edge_height(hwnd);
        spare_hidden_taskbar(hwnd, content);
    }
}

/// A taskbar that hides itself comes back when the pointer is at its edge of the
/// screen, but not if a window covers all of it.
fn spare_hidden_taskbar(hwnd: HWND, content: &mut RECT) {
    const FREE: i32 = 2;
    let mut bar = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
    let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: the sizes are the ones of the parameters.
    let hides = unsafe {
        SHAppBarMessage(ABM_GETSTATE, &mut bar) as u32 & ABS_AUTOHIDE != 0
            && GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut screen) != 0
    };
    if !hides {
        return;
    }
    let mut is_at = |edge: u32| {
        (bar.uEdge, bar.rc) = (edge, screen.rcMonitor);
        // SAFETY: as above.
        unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut bar) != 0 }
    };
    content.left += if is_at(ABE_LEFT) { FREE } else { 0 };
    content.top += if is_at(ABE_TOP) { FREE } else { 0 };
    content.right -= if is_at(ABE_RIGHT) { FREE } else { 0 };
    content.bottom -= if is_at(ABE_BOTTOM) { FREE } else { 0 };
}

/// How much higher the content is than winit thinks, in pixels. It still leaves room
/// for the title bar of the system.
fn surplus(hwnd: HWND) -> i32 {
    let mut around = RECT::default();
    // SAFETY: the window exists, and the rest are numbers.
    unsafe {
        let (style, more) = (GetWindowLongW(hwnd, GWL_STYLE) as u32, GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        AdjustWindowRectExForDpi(&mut around, style, 0, more, GetDpiForWindow(hwnd));
    }
    let edge = if is_maximized(hwnd) { edge_height(hwnd) } else { 0 };
    -around.top - edge
}

/// The height of the part at the top of a window where its size is changed.
fn edge_height(hwnd: HWND) -> i32 {
    // SAFETY: the window exists.
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

fn is_maximized(hwnd: HWND) -> bool {
    // SAFETY: the window exists.
    unsafe { IsZoomed(hwnd) != 0 }
}

fn is_minimized(hwnd: HWND) -> bool {
    // SAFETY: the window exists.
    unsafe { IsIconic(hwnd) != 0 }
}

/// Of the window with its frame.
fn size(hwnd: HWND) -> (i32, i32) {
    let mut area = RECT::default();
    // SAFETY: the window exists.
    unsafe { GetWindowRect(hwnd, &mut area) };
    (area.right - area.left, area.bottom - area.top)
}

/// Messages about the title bar have the place on the screen. It is negative on
/// screens at the left or above.
fn place_in_content(hwnd: HWND, l: LPARAM) -> POINT {
    let mut at = POINT { x: i32::from(l as i16), y: i32::from((l >> 16) as i16) };
    // SAFETY: the window exists.
    unsafe { ScreenToClient(hwnd, &mut at) };
    at
}

impl App {
    /// The buttons at the right end of the tabs. They only show what Windows tells about
    /// them, and are above everything else because they always work.
    pub(super) fn show_window_buttons(&self, ui: &Ui, tabs_end: f32) {
        let (Some(frame), Some(window)) = (FRAME.get(), &self.window) else { return };
        let bar = self.tabs_area;
        let left = bar.right() - BUTTONS.len() as f32 * WINDOWS_BUTTON;
        // No tab can be chosen while a question is open, but the window can be moved.
        let handle = if self.has_window() { bar.left() } else { tabs_end };
        let pixels = |points: f32| (points * self.ctx.pixels_per_point()).round() as i32;
        frame.title_bar.set(TitleBar {
            height: pixels(bar.bottom()),
            handle: pixels(handle),
            buttons: pixels(left),
            button: pixels(WINDOWS_BUTTON),
        });

        let painter = self.ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("window_buttons")));
        let palette = theme::palette(ui);
        let mut place = Rect::from_min_size(pos2(left, bar.top()), vec2(WINDOWS_BUTTON, bar.height()));
        for button in BUTTONS {
            let is_hovered = frame.hovered.get() == Some(button);
            let is_pressed = is_hovered && frame.pressed.get() == Some(button);
            let (fill, sign) = match (is_hovered, button) {
                (true, Button::Close) => (CLOSE.gamma_multiply(if is_pressed { 0.9 } else { 1.0 }), Color32::WHITE),
                (true, _) => (palette.strong.gamma_multiply(if is_pressed { 0.06 } else { 0.1 }), palette.strong),
                (false, _) if ui.input(|i| i.focused) => (Color32::TRANSPARENT, palette.strong),
                (false, _) => (Color32::TRANSPARENT, palette.weak),
            };
            painter.rect_filled(place, 0, fill);
            paint_sign(&painter, place, button, window.is_maximized(), sign);
            place = place.translate(vec2(WINDOWS_BUTTON, 0.0));
        }
    }
}

fn paint_sign(painter: &Painter, place: Rect, button: Button, is_maximized: bool, color: Color32) {
    let (sign, line) = (Rect::from_center_size(place.center(), Vec2::splat(SIGN)), Stroke::new(1.0, color));
    match button {
        Button::Minimize => {
            painter.hline(sign.x_range(), sign.center().y, line);
        }
        Button::Maximize if is_maximized => {
            // A window, and the corner of another one behind it.
            let front = Rect::from_min_max(sign.min + vec2(0.0, 2.0), sign.max - vec2(2.0, 0.0));
            painter.rect_stroke(front, 1, line, StrokeKind::Inside);
            let behind = sign.shrink(0.5);
            let (from, to) = (behind.left_top() + vec2(2.0, 0.0), behind.right_bottom() - vec2(0.0, 2.0));
            painter.line(vec![from, behind.right_top(), to], line);
        }
        Button::Maximize => {
            painter.rect_stroke(sign, 1, line, StrokeKind::Inside);
        }
        Button::Close => {
            painter.line_segment([sign.left_top(), sign.right_bottom()], line);
            painter.line_segment([sign.left_bottom(), sign.right_top()], line);
        }
    }
}
