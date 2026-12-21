//! Core of the PDF editor.
//!
//! * `document`  – the open file: pages, undo history, import, save
//! * `lexer`     – splits a content stream into operators *with byte ranges*
//! * `scene`     – interprets a page into editable text lines and pictures
//! * `edit`      – rewrites only the bytes that belong to an edited element
//! * `font`      – decodes and encodes text for the fonts found in a PDF
//! * `sysfont`   – embeds a matching system font when a PDF font lacks a letter
//! * `pdfium`    – rendering only; it never edits the user's file
//! * `print`     – the print dialog of the operating system
//! * `app`       – the user interface

pub mod app;
pub mod document;
pub mod edit;
pub mod font;
pub mod geom;
pub mod lexer;
pub mod pdfium;
pub mod print;
pub mod scene;
pub mod sysfont;
