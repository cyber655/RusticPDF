//! Core of the PDF editor.
//!
//! By the makers of detailed-charts.com: <https://www.detailed-charts.com/>
//!
//! * `document`  – the open file: pages, undo history, import, save
//! * `lexer`     – splits a content stream into operators *with byte ranges*
//! * `scene`     – interprets a page into editable text lines, pictures and shapes
//! * `group`     – everything in an area of a page, selected together
//! * `shape`     – which pieces are one line or box, and how it changes
//! * `edit`      – rewrites only the bytes that belong to an edited element
//! * `flow`      – line breaks while typing, and the paragraphs they need
//! * `room`      – moves what is below a growing text down, or to a new page
//! * `form`      – reads and fills in the fields of forms
//! * `addresses` – finds addresses that are only written in a text
//! * `link`      – finds out where the links on a page lead, adds and changes them
//! * `picture`   – reads picture files to put them on a page
//! * `font`      – decodes and encodes text for the fonts found in a PDF
//! * `sysfont`   – embeds a matching system font when a PDF font lacks a letter
//! * `ocr`       – reads the text in pictures of pages, such as scans
//! * `pdfium`    – rendering only; it never edits the user's file
//! * `shrink`    – makes the pictures of a saved file smaller
//! * `print`     – the print dialog of the operating system
//! * `menu`      – the menus at the top of the screen (macOS)
//! * `open_files` – PDFs that are opened with the app in the Finder (macOS)
//! * `snap`      – filling the screen by dragging the window to its top (macOS)
//! * `app`       – the user interface

mod addresses;
pub mod app;
pub mod document;
pub mod edit;
pub mod flow;
pub mod font;
pub mod form;
mod freefonts;
pub mod geom;
pub mod group;
pub mod lexer;
pub mod link;
#[cfg(target_os = "macos")]
pub mod menu;
pub mod ocr;
#[cfg(target_os = "macos")]
pub mod open_files;
pub mod pdfium;
pub mod picture;
pub mod print;
pub mod room;
pub mod scene;
pub mod shape;
pub mod shrink;
#[cfg(target_os = "macos")]
pub mod snap;
pub mod sysfont;
