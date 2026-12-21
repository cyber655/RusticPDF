//! Drags a real but invisible window with a pretended mouse. macOS only allows
//! windows on the main thread, so this runs without the usual test harness.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSScreen, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};
    use pdf_editor::snap::{Mouse, install_with};
    use std::sync::Mutex;

    static MOUSE: Mutex<(bool, f64, f64)> = Mutex::new((false, 0.0, 0.0));

    fn wait(seconds: f64) {
        NSRunLoop::mainRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
    }

    /// Press at `from`, move the window along in steps, release at `to`.
    fn drag(window: &NSWindow, from: NSPoint, to: NSPoint) {
        *MOUSE.lock().unwrap() = (true, from.x, from.y);
        let mut last = from;
        for i in 1..=10 {
            let k = i as f64 / 10.0;
            // Whole points, as macOS rounds the position of a window.
            let step = |a: f64, b: f64| a + ((b - a) * k).round();
            let at = NSPoint::new(step(from.x, to.x), step(from.y, to.y));
            *MOUSE.lock().unwrap() = (true, at.x, at.y);
            let o = window.frame().origin;
            window.setFrameOrigin(NSPoint::new(o.x + at.x - last.x, o.y + at.y - last.y));
            last = at;
            wait(0.03);
        }
        MOUSE.lock().unwrap().0 = false;
        wait(0.4);
    }

    fn window(style: NSWindowStyleMask, frame: NSRect, mtm: MainThreadMarker) -> Retained<NSWindow> {
        // SAFETY: the window is released by `Retained` alone.
        unsafe {
            let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                style,
                NSBackingStoreType::Buffered,
                true,
            );
            w.setReleasedWhenClosed(false);
            w.setFrame_display(frame, false);
            w
        }
    }

    pub fn main() {
        let mtm = MainThreadMarker::new().unwrap();
        let _app = NSApplication::sharedApplication(mtm);
        let Some(screen) = NSScreen::mainScreen(mtm) else { return println!("no screen, nothing tested") };
        let (all, usable) = (screen.frame(), screen.visibleFrame());
        install_with(Mouse {
            pressed: || MOUSE.lock().unwrap().0,
            at: || {
                let m = MOUSE.lock().unwrap();
                NSPoint::new(m.1, m.2)
            },
        });
        let normal = NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable;
        let start = NSRect::new(NSPoint::new(usable.min().x + 100.0, usable.min().y + 80.0), NSSize::new(700.0, 500.0));
        let title = |w: &NSWindow| NSPoint::new(w.frame().origin.x + 200.0, w.frame().max().y - 10.0);
        let up = |x: f64| NSPoint::new(x, all.max().y - 1.0);

        let w = window(normal, start, mtm);
        // Somewhere in the middle, or just below the menu bar: nothing happens.
        drag(&w, title(&w), NSPoint::new(title(&w).x + 50.0, title(&w).y + 20.0));
        assert_eq!(w.frame().size, start.size);
        drag(&w, title(&w), NSPoint::new(title(&w).x, usable.max().y - 12.0));
        assert_eq!(w.frame().size, start.size);
        // To the very top: fills the screen, but is no full screen window.
        drag(&w, title(&w), up(title(&w).x));
        assert_eq!(w.frame(), usable);
        assert!(!w.styleMask().contains(NSWindowStyleMask::FullScreen));
        // A nudge does nothing, pulling it down brings the old size back.
        drag(&w, title(&w), NSPoint::new(title(&w).x, title(&w).y - 4.0));
        assert_eq!(w.frame().size, usable.size);
        let to = NSPoint::new(usable.max().x - 300.0, usable.max().y - 200.0);
        drag(&w, NSPoint::new(usable.max().x - 320.0, title(&w).y), to);
        assert_eq!(w.frame().size, start.size);
        let (frame, below) = (w.frame(), w.frame().max().y - to.y);
        assert!(to.x > frame.min().x && to.x < frame.max().x && (0.0..30.0).contains(&below), "{frame:?} {to:?}");
        // And up again, even if macOS or the user changed the size in between.
        drag(&w, title(&w), up(title(&w).x));
        assert_eq!(w.frame(), usable);
        w.setFrame_display(start, false);
        drag(&w, title(&w), NSPoint::new(title(&w).x + 50.0, title(&w).y - 30.0));
        assert_eq!(w.frame().size, start.size);
        // A double click on the title bar brings the old size back as well.
        drag(&w, title(&w), up(title(&w).x));
        assert_eq!(w.frame(), usable);
        w.zoom(None);
        wait(0.3);
        assert_eq!(w.frame().size, start.size);
        // Moving without the mouse and windows of a fixed size are left alone.
        w.setFrameOrigin(NSPoint::new(usable.min().x, usable.max().y - 500.0));
        wait(0.3);
        assert_eq!(w.frame().size, start.size);
        let fixed = window(NSWindowStyleMask::Titled, start, mtm);
        drag(&fixed, title(&fixed), up(title(&fixed).x));
        assert_eq!(fixed.frame().size, start.size);
        println!("dragging to the top works");
    }
}
