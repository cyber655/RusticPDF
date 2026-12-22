//! Minimal PDFium binding, used for rendering, repairing and checking files.
//!
//! PDFium is not thread-safe, so one worker thread owns it and everything else
//! talks to that thread through [`Engine`].

use anyhow::{Context, Result, anyhow, bail};
use libloading::Library;
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_ulong, c_void};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The error for a protected file whose password is missing or wrong.
#[derive(Clone, Copy, Debug)]
pub struct PasswordNeeded;

impl std::fmt::Display for PasswordNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the file is protected with a password")
    }
}

impl std::error::Error for PasswordNeeded {}

type Doc = *mut c_void;
type Page = *mut c_void;
type Bitmap = *mut c_void;
type Font = *mut c_void;

#[repr(C)]
struct FsMatrix {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

#[repr(C)]
struct FsRect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

/// `FPDF_FILEWRITE` with our output buffer appended.
#[repr(C)]
struct FileWrite {
    version: c_int,
    write: unsafe extern "C" fn(*mut FileWrite, *const c_void, c_ulong) -> c_int,
    out: Vec<u8>,
}

unsafe extern "C" fn write_block(this: *mut FileWrite, data: *const c_void, len: c_ulong) -> c_int {
    // SAFETY: PDFium passes back the struct we gave it and a valid buffer.
    unsafe { (*this).out.extend_from_slice(std::slice::from_raw_parts(data.cast(), len as usize)) };
    1
}

macro_rules! api {
    ($($name:ident($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Api { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* _lib: Library }
        impl Api {
            unsafe fn load(lib: Library) -> Result<Self> {
                Ok(Self {
                    $($name: *unsafe { lib.get(concat!(stringify!($name), "\0").as_bytes()) }
                        .with_context(|| concat!("PDFium has no ", stringify!($name)))?,)*
                    _lib: lib,
                })
            }
        }
    };
}

api! {
    FPDF_InitLibrary();
    FPDF_GetLastError() -> c_ulong;
    FPDF_LoadMemDocument64(*const c_void, usize, *const c_char) -> Doc;
    FPDF_CloseDocument(Doc);
    FPDF_CreateNewDocument() -> Doc;
    FPDF_GetPageCount(Doc) -> c_int;
    FPDF_LoadPage(Doc, c_int) -> Page;
    FPDF_ClosePage(Page);
    FPDF_GetPageWidthF(Page) -> f32;
    FPDF_GetPageHeightF(Page) -> f32;
    FPDFBitmap_CreateEx(c_int, c_int, c_int, *mut c_void, c_int) -> Bitmap;
    FPDFBitmap_FillRect(Bitmap, c_int, c_int, c_int, c_int, c_ulong) -> c_int;
    FPDFBitmap_Destroy(Bitmap);
    FPDF_RenderPageBitmapWithMatrix(Bitmap, Page, *const FsMatrix, *const FsRect, c_int);
    FPDF_SaveAsCopy(Doc, *mut FileWrite, c_ulong) -> c_int;
    FPDFText_LoadStandardFont(Doc, *const c_char) -> Font;
    FPDFFont_GetGlyphWidth(Font, u32, f32, *mut f32) -> c_int;
    FPDFFont_Close(Font);
}

const BITMAP_BGRX: c_int = 3;
const RENDER_ANNOTATIONS: c_int = 0x01;
const REVERSE_BYTE_ORDER: c_int = 0x10;
const SAVE_COMPLETE_AND_DECRYPTED: c_ulong = 2 | 4;

/// A render job in device pixels: the full page is `page_px` large and the
/// result covers `size` pixels starting at `origin`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub page_px: [f32; 2],
    pub origin: [f32; 2],
    pub size: [u32; 2],
}

pub struct Image {
    pub size: [u32; 2],
    pub rgba: Vec<u8>,
}

pub struct Pdfium {
    api: Api,
}

/// Closes the document when dropped. Borrows the bytes, which PDFium reads lazily.
struct Opened<'a> {
    api: &'a Api,
    doc: Doc,
    _bytes: &'a [u8],
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        // SAFETY: `doc` came from FPDF_LoadMemDocument64 and is closed once.
        unsafe { (self.api.FPDF_CloseDocument)(self.doc) }
    }
}

fn library_candidates() -> Vec<PathBuf> {
    let name = libloading::library_filename("pdfium");
    let mut dirs = vec![];
    if let Ok(exe) = std::env::current_exe().and_then(|p| p.canonicalize())
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.to_path_buf());
        dirs.push(dir.join("../Frameworks"));
    }
    // While developing. Other systems than macOS use what fetch-pdfium.sh downloads.
    let vendor = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor");
    let downloaded = vendor.join(format!("pdfium-{}-{}", std::env::consts::OS, std::env::consts::ARCH));
    dirs.extend([vendor.join("pdfium/lib"), downloaded.join("lib"), downloaded.join("bin")]);
    dirs.into_iter().map(|d| d.join(&name)).collect()
}

impl Pdfium {
    fn load() -> Result<Self> {
        let candidates = library_candidates();
        let path = candidates
            .iter()
            .find(|p| p.exists())
            .ok_or_else(|| anyhow!("PDFium library not found. Looked in: {candidates:?}"))?;
        // SAFETY: loading the PDFium build shipped with the app; the signatures
        // above match its public headers.
        let api = unsafe { Api::load(Library::new(path)?)? };
        unsafe { (api.FPDF_InitLibrary)() };
        Ok(Self { api })
    }

    fn open<'a>(&'a self, bytes: &'a [u8], password: Option<&str>) -> Result<Opened<'a>> {
        let password = password.map(CString::new).transpose().context("This password cannot be used")?;
        let password_ptr = password.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
        // SAFETY: `Opened` borrows `bytes`, keeping them alive long enough. The
        // password is only read during the call.
        let doc = unsafe { (self.api.FPDF_LoadMemDocument64)(bytes.as_ptr().cast(), bytes.len(), password_ptr) };
        if doc.is_null() {
            const ERR_PASSWORD: c_ulong = 4;
            if unsafe { (self.api.FPDF_GetLastError)() } == ERR_PASSWORD {
                return Err(PasswordNeeded.into());
            }
            bail!("the file is not a readable PDF");
        }
        Ok(Opened { api: &self.api, doc, _bytes: bytes })
    }

    pub fn page_count(&self, bytes: &[u8], password: Option<&str>) -> Result<usize> {
        let doc = self.open(bytes, password)?;
        Ok(unsafe { (self.api.FPDF_GetPageCount)(doc.doc) }.max(0) as usize)
    }

    /// Load and re-save a damaged file, which rebuilds its structure. The result
    /// is no longer encrypted.
    pub fn repair(&self, bytes: &[u8], password: Option<&str>) -> Result<Vec<u8>> {
        let doc = self.open(bytes, password)?;
        let mut w = FileWrite { version: 1, write: write_block, out: vec![] };
        if unsafe { (self.api.FPDF_SaveAsCopy)(doc.doc, &mut w, SAVE_COMPLETE_AND_DECRYPTED) } == 0 {
            bail!("PDFium could not repair the file");
        }
        Ok(w.out)
    }

    pub fn render(&self, bytes: &[u8], page: usize, view: View) -> Result<Image> {
        let doc = self.open(bytes, None)?;
        let [w, h] = view.size;
        let stride = w as usize * 4;
        let mut rgba = vec![255u8; stride * h as usize];
        // SAFETY: the bitmap wraps `rgba`, which outlives it; every handle is
        // checked for null and released on all paths.
        unsafe {
            let page = (self.api.FPDF_LoadPage)(doc.doc, page as c_int);
            if page.is_null() {
                bail!("page could not be rendered");
            }
            let bmp = (self.api.FPDFBitmap_CreateEx)(
                w as c_int,
                h as c_int,
                BITMAP_BGRX,
                rgba.as_mut_ptr().cast(),
                stride as c_int,
            );
            if bmp.is_null() {
                (self.api.FPDF_ClosePage)(page);
                bail!("not enough memory to render the page");
            }
            (self.api.FPDFBitmap_FillRect)(bmp, 0, 0, w as c_int, h as c_int, 0xFFFF_FFFF);
            let m = FsMatrix {
                a: view.page_px[0] / (self.api.FPDF_GetPageWidthF)(page).max(0.01),
                b: 0.0,
                c: 0.0,
                d: view.page_px[1] / (self.api.FPDF_GetPageHeightF)(page).max(0.01),
                e: -view.origin[0],
                f: -view.origin[1],
            };
            let clip = FsRect { left: 0.0, top: 0.0, right: w as f32, bottom: h as f32 };
            (self.api.FPDF_RenderPageBitmapWithMatrix)(
                bmp,
                page,
                &m,
                &clip,
                RENDER_ANNOTATIONS | REVERSE_BYTE_ORDER,
            );
            (self.api.FPDFBitmap_Destroy)(bmp);
            (self.api.FPDF_ClosePage)(page);
        }
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Ok(Image { size: view.size, rgba })
    }

    /// Glyph widths (1/1000 em) of the standard fonts, which PDFs may use
    /// without storing any widths themselves.
    fn standard_widths(&self) -> StdWidths {
        let mut out = HashMap::new();
        // SAFETY: handles are checked and released in reverse order.
        unsafe {
            let doc = (self.api.FPDF_CreateNewDocument)();
            for name in STANDARD_FONTS {
                let c = CString::new(name).unwrap();
                let font = (self.api.FPDFText_LoadStandardFont)(doc, c.as_ptr());
                if font.is_null() {
                    continue;
                }
                let mut table = HashMap::new();
                for ch in crate::font::common_chars() {
                    let mut w = 0f32;
                    if (self.api.FPDFFont_GetGlyphWidth)(font, ch as u32, 1000.0, &mut w) != 0 {
                        table.insert(ch, w as f64);
                    }
                }
                out.insert(name, table);
                (self.api.FPDFFont_Close)(font);
            }
            (self.api.FPDF_CloseDocument)(doc);
        }
        out
    }
}

pub const STANDARD_FONTS: [&str; 12] = [
    "Helvetica",
    "Helvetica-Bold",
    "Helvetica-Oblique",
    "Helvetica-BoldOblique",
    "Times-Roman",
    "Times-Bold",
    "Times-Italic",
    "Times-BoldItalic",
    "Courier",
    "Courier-Bold",
    "Courier-Oblique",
    "Courier-BoldOblique",
];

pub type StdWidths = HashMap<&'static str, HashMap<char, f64>>;

type Job = Box<dyn FnOnce(&Pdfium) + Send>;

/// PDFium crashes if two threads use it at once, even with different documents.
/// The app has one engine, but nothing keeps a test from starting another.
static IN_USE: Mutex<()> = Mutex::new(());

fn use_alone() -> MutexGuard<'static, ()> {
    IN_USE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Handle to the thread that owns PDFium.
#[derive(Clone)]
pub struct Engine {
    jobs: Sender<Job>,
    pub std_widths: std::sync::Arc<StdWidths>,
}

impl Engine {
    pub fn start() -> Result<Self> {
        let (jobs, inbox): (Sender<Job>, Receiver<Job>) = channel();
        let (ready, started) = channel();
        std::thread::Builder::new().name("pdfium".into()).spawn(move || {
            let alone = use_alone();
            let started = Pdfium::load().map(|p| (p.standard_widths(), p));
            drop(alone);
            match started {
                Ok((widths, p)) => {
                    let _ = ready.send(Ok(widths));
                    for job in inbox {
                        let _alone = use_alone();
                        job(&p);
                    }
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            }
        })?;
        let std_widths = started.recv().context("PDFium did not start")??.into();
        Ok(Self { jobs, std_widths })
    }

    /// Queue work without waiting for it.
    pub fn spawn(&self, job: impl FnOnce(&Pdfium) + Send + 'static) {
        let _ = self.jobs.send(Box::new(job));
    }

    /// Run work and wait for the result.
    pub fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Pdfium) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = channel();
        self.spawn(move |p| {
            let _ = tx.send(job(p));
        });
        rx.recv().context("the PDF engine stopped")?
    }
}
