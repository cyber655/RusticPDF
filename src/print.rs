//! Printing through the dialog of the operating system, which brings the
//! preview, the choice of printer and paper, page ranges and "Save as PDF".
//! That is macOS only; elsewhere the PDF viewer of the system takes over.

#[cfg(target_os = "macos")]
mod native {
    use anyhow::{Context, Result};
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSGraphicsContext, NSPrintInfo, NSPrintOperation, NSPrintPanelOptions, NSPrintSaveJob, NSView,
    };
    use objc2_core_graphics::CGContext;
    use objc2_foundation::{NSCopying, NSData, NSInteger, NSPoint, NSRange, NSRect, NSSize, NSString};
    use objc2_pdf_kit::{PDFDisplayBox, PDFDocument};
    use std::path::Path;

    fn paper() -> Option<NSSize> {
        Some(NSPrintOperation::currentOperation(MainThreadMarker::new()?)?.printInfo().paperSize())
    }

    // PDFKit could print by itself, but it moves pages off the middle of the
    // paper and shrinks them even if they have exactly the size of the paper.
    define_class!(
        /// Draws one page per sheet, centered, in original size if it fits.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = Retained<PDFDocument>]
        struct Sheets;

        impl Sheets {
            #[unsafe(method(knowsPageRange:))]
            fn knows_page_range(&self, range: *mut NSRange) -> bool {
                if let Some(size) = paper() {
                    self.setFrameSize(size);
                }
                // SAFETY: AppKit passes a valid place for the result.
                unsafe { *range = NSRange::new(1, self.ivars().pageCount()) };
                true
            }

            #[unsafe(method(rectForPage:))]
            fn rect_for_page(&self, _page: NSInteger) -> NSRect {
                let size = paper().unwrap_or(self.frame().size);
                self.setFrameSize(size);
                NSRect::new(NSPoint::ZERO, size)
            }

            /// The sheet is the whole paper, not just the part the printer can reach.
            #[unsafe(method(locationOfPrintRect:))]
            fn location_of_print_rect(&self, _rect: NSRect) -> NSPoint {
                NSPoint::ZERO
            }

            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: NSRect) {
                self.draw_page();
            }
        }
    );

    impl Sheets {
        fn new(doc: Retained<PDFDocument>, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(doc);
            let frame = NSRect::new(NSPoint::ZERO, NSSize::new(595.0, 842.0));
            // SAFETY: the designated initializer of NSView.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        fn draw_page(&self) -> Option<()> {
            let operation = NSPrintOperation::currentOperation(self.mtm())?;
            let (number, info) = (operation.currentPage(), operation.printInfo());
            let paper = info.paperSize();
            let page = unsafe { self.ivars().pageAtIndex(usize::try_from(number - 1).ok()?) }?;
            let graphics = NSGraphicsContext::currentContext()?;
            // The context of the preview forwards this message to another object,
            // which a direct call does not accept in debug builds.
            // SAFETY: returns a CGContext, which lives as long as `graphics`.
            let context = unsafe {
                let context: *mut AnyObject = msg_send![&*graphics, performSelector: sel!(CGContext)];
                context.cast::<CGContext>().as_ref()
            };
            let shown = unsafe { page.boundsForBox(PDFDisplayBox::CropBox) }.size;
            let (mut w, mut h) = (shown.width, shown.height);
            if unsafe { page.rotation() } % 180 != 0 {
                std::mem::swap(&mut w, &mut h);
            }
            // Wide pages on upright paper, and the other way round, are turned.
            let turned = (w > h) != (paper.width > paper.height) && w != h;
            let (across, down) = if turned { (h, w) } else { (w, h) };
            let fit = (paper.width / across.max(1.0)).min(paper.height / down.max(1.0)).min(1.0);
            // The "Scaling" of the dialog is left to the view.
            let k = fit * info.scalingFactor();
            CGContext::save_g_state(context);
            CGContext::translate_ctm(context, paper.width / 2.0, paper.height / 2.0);
            if turned {
                CGContext::rotate_ctm(context, std::f64::consts::FRAC_PI_2);
            }
            CGContext::scale_ctm(context, k, k);
            CGContext::translate_ctm(context, -w / 2.0, -h / 2.0);
            if let Some(context) = context {
                // SAFETY: valid objects, on the main thread.
                unsafe { page.drawWithBox_toContext(PDFDisplayBox::CropBox, context) };
            }
            CGContext::restore_g_state(context);
            Some(())
        }
    }

    fn operation(pdf: &[u8], title: &str, info: &NSPrintInfo) -> Result<Retained<NSPrintOperation>> {
        let mtm = MainThreadMarker::new().context("Printing only works from the main window")?;
        // The pages bring their own margins.
        info.setLeftMargin(0.0);
        info.setRightMargin(0.0);
        info.setTopMargin(0.0);
        info.setBottomMargin(0.0);
        info.setHorizontallyCentered(false);
        info.setVerticallyCentered(false);
        // SAFETY: plain calls with valid objects, on the main thread.
        let doc = unsafe { PDFDocument::initWithData(PDFDocument::alloc(), &NSData::with_bytes(pdf)) }
            .context("macOS cannot print this document")?;
        for i in 0..unsafe { doc.pageCount() } {
            let Some(page) = (unsafe { doc.pageAtIndex(i) }) else { continue };
            for a in unsafe { page.annotations() } {
                // Some notes and buttons are only meant for the screen, or for paper.
                unsafe { a.setShouldDisplay(a.shouldPrint()) };
            }
        }
        let operation = NSPrintOperation::printOperationWithView_printInfo(&Sheets::new(doc, mtm), info);
        operation.setJobTitle(Some(&NSString::from_str(title)));
        Ok(operation)
    }

    /// Show the print dialog and wait until it is closed.
    pub fn show_dialog(pdf: &[u8], title: &str) -> Result<()> {
        let operation = operation(pdf, title, &NSPrintInfo::sharedPrintInfo().copy())?;
        let panel = operation.printPanel();
        panel.setOptions(
            NSPrintPanelOptions::ShowsCopies
                | NSPrintPanelOptions::ShowsPageRange
                | NSPrintPanelOptions::ShowsPaperSize
                | NSPrintPanelOptions::ShowsOrientation
                | NSPrintPanelOptions::ShowsScaling
                | NSPrintPanelOptions::ShowsPreview,
        );
        // False also means "canceled"; real failures are reported by macOS.
        operation.runOperation();
        Ok(())
    }

    /// Print into a PDF file without a dialog or a printer, to check the result.
    pub fn to_file(pdf: &[u8], path: &Path, scale: f64) -> Result<()> {
        use objc2::runtime::ProtocolObject;
        use objc2_app_kit::NSPrintJobSavingURL;
        use objc2_foundation::NSURL;
        let info = NSPrintInfo::sharedPrintInfo().copy();
        info.setScalingFactor(scale);
        let url = NSURL::from_file_path(path).context("bad path")?;
        // SAFETY: the key belongs to a URL, as documented; both live long enough.
        unsafe {
            info.setJobDisposition(NSPrintSaveJob);
            let url: &AnyObject = &url;
            info.dictionary().setObject_forKey(url, ProtocolObject::from_ref(NSPrintJobSavingURL));
        }
        let operation = operation(pdf, "test", &info)?;
        operation.setShowsPrintPanel(false);
        operation.setShowsProgressPanel(false);
        anyhow::ensure!(operation.runOperation(), "printing failed");
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub use native::{show_dialog, to_file};

/// Without a print dialog of our own, the PDF viewer of the system prints. It
/// opens a copy, so that changes that are not saved yet are included.
#[cfg(not(target_os = "macos"))]
pub fn show_dialog(pdf: &[u8], title: &str) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let path = private_folder()?.join(std::path::Path::new(title).file_name().unwrap_or("Document.pdf".as_ref()));
    std::fs::write(&path, pdf)?;
    let viewer = if cfg!(windows) { "explorer" } else { "xdg-open" };
    std::process::Command::new(viewer).arg(&path).spawn().context("No PDF viewer found to print with")?;
    Ok(())
}

/// A new folder for temporary files that other users cannot look into.
#[cfg(not(target_os = "macos"))]
fn private_folder() -> std::io::Result<std::path::PathBuf> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let folder = std::env::temp_dir().join(format!("pdf-editor-{}-{now}", std::process::id()));
    #[allow(unused_mut)]
    let mut new = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
    new.create(&folder)?;
    Ok(folder)
}
