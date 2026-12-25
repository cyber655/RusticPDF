//! What the windowing library does not know: the pointer position while a file
//! is dragged over the window on macOS, the button of the mouse, and what there
//! is to paste.

use eframe::egui::{ColorImage, Context, Pos2};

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

/// Whether the main button of the mouse is down, no matter in which window.
#[cfg(target_os = "macos")]
pub fn is_mouse_down() -> bool {
    objc2_app_kit::NSEvent::pressedMouseButtons() & 1 == 1
}

/// Nobody asks on other systems.
#[cfg(not(target_os = "macos"))]
pub fn is_mouse_down() -> bool {
    false
}

/// The picture in the clipboard. The windowing library only looks for one if
/// there is no text at all.
pub fn clipboard_picture() -> Option<ColorImage> {
    let image = arboard::Clipboard::new().ok()?.get_image().ok()?;
    Some(ColorImage::from_rgba_unmultiplied([image.width, image.height], &image.bytes))
}

/// Whether the clipboard has text or a picture. Only asks for the kind of content: macOS
/// may warn the user about apps that read the clipboard without being told to.
#[cfg(target_os = "macos")]
pub fn can_paste() -> bool {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSPasteboardTypeTIFF};
    use objc2_foundation::NSArray;
    // Other kinds of pictures are offered as TIFF, too.
    // SAFETY: constants of AppKit, which is linked and never changes them.
    let usable = NSArray::from_slice(&unsafe { [NSPasteboardTypeString, NSPasteboardTypeTIFF] });
    NSPasteboard::generalPasteboard().availableTypeFromArray(&usable).is_some()
}

#[cfg(not(target_os = "macos"))]
pub fn can_paste() -> bool {
    true
}
