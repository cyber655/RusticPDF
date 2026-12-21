//! Dragging the window to the top of the screen makes it fill the screen, but
//! does not switch to full screen mode. Dragging it away again brings back the
//! old size. Windows and most Linux desktops do this by themselves. So does
//! macOS, but only if the mouse rests at the edge for a moment.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{ClassType, MainThreadMarker};
use objc2_app_kit::{NSEvent, NSPanel, NSScreen, NSWindow, NSWindowDidMoveNotification, NSWindowStyleMask};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObjectProtocol, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize,
    NSTimer,
};
use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

/// Where the mouse is and whether its button is down. Tests bring their own.
#[derive(Clone, Copy)]
pub struct Mouse {
    pub pressed: fn() -> bool,
    pub at: fn() -> NSPoint,
}

#[derive(Default)]
struct State {
    /// The window is being dragged; its size when that began.
    drag: Option<NSSize>,
    /// The window fills the screen because of us: that frame, and the size before.
    filled: Option<(NSRect, NSSize)>,
}

/// macOS gets this long (seconds) to fill the screen by itself.
const PATIENCE: f64 = 0.15;
/// How far a filled window has to be pulled down to get its old size back.
const PULL: f64 = 8.0;

pub fn install() {
    install_with(Mouse { pressed: || NSEvent::pressedMouseButtons() & 1 == 1, at: NSEvent::mouseLocation });
}

pub fn install_with(mouse: Mouse) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let state = Rc::new(RefCell::new(State::default()));
    let moved = RcBlock::new(move |n: NonNull<NSNotification>| {
        // SAFETY: valid during the call. Windows only move on the main thread.
        let window = unsafe { n.as_ref() }.object().and_then(|o| o.downcast::<NSWindow>().ok());
        let Some(window) = window.filter(|w| is_main_kind(w)) else { return };
        if state.borrow().drag.is_none() && (mouse.pressed)() {
            state.borrow_mut().drag = Some(window.frame().size);
            follow(window, state.clone(), mouse, mtm);
        }
    });
    // SAFETY: the block has the documented signature. The observer is meant to
    // last as long as the app.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowDidMoveNotification),
            None,
            None,
            &moved,
        )
    };
    std::mem::forget(observer);
}

/// Dialogs keep their size.
fn is_main_kind(window: &NSWindow) -> bool {
    let style = window.styleMask();
    style.contains(NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable)
        && !style.contains(NSWindowStyleMask::FullScreen)
        && !window.isKindOfClass(NSPanel::class())
}

/// Call `tick` again and again until it returns false. Also runs while the
/// system is busy moving the window.
fn every(seconds: f64, tick: impl Fn() -> bool + 'static) {
    let block = RcBlock::new(move |timer: NonNull<NSTimer>| {
        if !tick() {
            // SAFETY: valid during the call.
            unsafe { timer.as_ref() }.invalidate();
        }
    });
    // SAFETY: the timer runs on the main run loop, the thread the block belongs to.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(seconds, true, &block);
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

/// Watch a drag until the mouse button is released.
fn follow(window: Retained<NSWindow>, state: Rc<RefCell<State>>, mouse: Mouse, mtm: MainThreadMarker) {
    every(1.0 / 60.0, move || {
        let Some(size) = state.borrow().drag else { return false };
        // Pulling at an edge can move the window as well.
        if window.inLiveResize() || !is_main_kind(&window) {
            state.borrow_mut().drag = None;
            return false;
        }
        if (mouse.pressed)() {
            restore(&window, &state, (mouse.at)());
            return true;
        }
        state.borrow_mut().drag = None;
        let (at, frame) = ((mouse.at)(), window.frame());
        if let Some(screen) = screen_with_top_at(at, mtm)
            && frame.size == size
            && frame != screen
        {
            let (window, state) = (window.clone(), state.clone());
            every(PATIENCE, move || {
                if window.frame() == frame && !(mouse.pressed)() {
                    // Zooming remembers the old size, so that a double click on
                    // the title bar brings it back. It may pick another screen.
                    if !window.isZoomed() {
                        window.zoom(None);
                    }
                    if window.frame() != screen {
                        window.setFrame_display(screen, true);
                    }
                    state.borrow_mut().filled = Some((window.frame(), frame.size));
                }
                false
            });
        }
        false
    });
}

/// The usable area of the screen whose top edge or menu bar is at this point.
fn screen_with_top_at(at: NSPoint, mtm: MainThreadMarker) -> Option<NSRect> {
    NSScreen::screens(mtm).iter().find_map(|s| {
        let (all, usable) = (s.frame(), s.visibleFrame());
        let inside = at.x >= all.min().x && at.x <= all.max().x && at.y <= all.max().y + 1.0;
        (inside && at.y >= usable.max().y - 1.0).then_some(usable)
    })
}

/// Give a window that is pulled away from the top its old size back, below the mouse.
fn restore(window: &NSWindow, state: &RefCell<State>, at: NSPoint) {
    let Some((filled, before)) = state.borrow().filled else { return };
    let frame = window.frame();
    if frame.size != filled.size {
        // Changed in some other way since.
        state.borrow_mut().filled = None;
        return;
    }
    let top = frame.max().y;
    if filled.max().y - top < PULL {
        return;
    }
    let along = ((at.x - frame.origin.x) / frame.size.width).clamp(0.0, 1.0);
    let origin = NSPoint::new(at.x - along * before.width, top - before.height);
    let mut state = state.borrow_mut();
    state.filled = None;
    state.drag = Some(before);
    drop(state);
    window.setFrame_display(NSRect::new(origin, before), true);
}
