//! What the windowing library does not know: the pointer position while a file
//! is dragged over the window on macOS, and whether there is text to paste.

use eframe::egui::{Context, Pos2};

pub fn drop_position(ctx: &Context) -> Option<Pos2> {
    native_position(ctx).or_else(|| ctx.input(|i| i.pointer.latest_pos()))
}

#[cfg(target_os = "macos")]
fn native_position(ctx: &Context) -> Option<Pos2> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSEvent, NSScreen};
    let window = ctx.input(|i| i.viewport().inner_rect)?;
    // Cocoa measures from the bottom left of the primary screen.
    let primary = NSScreen::screens(MainThreadMarker::new()?).firstObject()?.frame();
    let p = NSEvent::mouseLocation();
    let zoom = ctx.zoom_factor();
    let global = Pos2::new(p.x as f32, (primary.size.height - p.y) as f32) / zoom;
    Some(global - window.min.to_vec2())
}

#[cfg(not(target_os = "macos"))]
fn native_position(_: &Context) -> Option<Pos2> {
    None
}

/// Whether the clipboard has text. Only asks for the kind of content: macOS
/// may warn the user about apps that read the clipboard without being told to.
#[cfg(target_os = "macos")]
pub fn clipboard_has_text() -> bool {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use objc2_foundation::NSArray;
    // SAFETY: a constant of AppKit, which is linked and never changes it.
    let text = NSArray::from_slice(&[unsafe { NSPasteboardTypeString }]);
    NSPasteboard::generalPasteboard().availableTypeFromArray(&text).is_some()
}

#[cfg(not(target_os = "macos"))]
pub fn clipboard_has_text() -> bool {
    true
}
