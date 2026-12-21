<div align="center">

<img src="assets/icon.svg" width="112" height="112" alt="">

# Simple Lightweight PDF Editor built in Rust

Edit text, pictures and pages directly in the PDF.

[Features](#features) · [Install](#install) · [Shortcuts](#shortcuts) · [Build](#build) · [How it works](#how-it-works) · [License](#license)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshot-dark.png">
  <img src="assets/screenshot-light.png" width="900" alt="The editor with an open PDF: pages on the left, a selected paragraph in the middle, its settings on the right">
</picture>

<a href="https://www.detailed-charts.com/"><img src="assets/detailed-charts.svg" width="20" height="20" align="center" alt=""></a>
By the makers of **[detailed-charts.com](https://www.detailed-charts.com/)**: interactive quarterly charts of the largest listed companies.

</div>

## Features

- **Text**: double-click and type. Move, turn, resize, recolor or delete it by paragraph, line, word or single letter.
- **Room for more**: when text gets longer, everything below moves down, onto a new page if needed.
- **Pictures**: add, move, turn and resize them, with the mouse or with exact numbers.
- **Pages**: drop in other PDFs, drag pages to reorder them, add empty ones, delete what you don't need.
- **History**: undo everything, or jump back to any of the last 200 changes.
- **Print**: with a preview, in original size, including changes you have not saved yet.
- **Every PDF version** from 1.0 to 2.0 can be opened and edited.

<details>
<summary><b>The details</b></summary>

<br>

**Typing.** A box shows the width of the text: a line that gets too long continues on the next one. Selected by paragraph
(the default), the whole paragraph is one text box, and words also move up again when there is room.

**New lines** typed with <kbd>Shift</kbd> <kbd>Enter</kbd> stay part of the paragraph, also after saving.

**Line spacing** of a paragraph is set in the panel on the right, from 0.7 to 2.5. What is below makes way.

**Making room** moves text, pictures, lines, boxes and links. Large gaps are used up first, and footers stay. What no longer
fits goes to a new page right after this one. A box or table frame *around* the text does not grow with it.
“Move what is below down” in the panel on the right turns this off.

**Copy and paste** also works with a right-click. It copies the marked text, or else the selected paragraph, line or word.
Pasting puts text where the pointer is: into the text there, or as new text.

**Adding.** “Add” in the toolbar puts new text (click where it should start) or a picture (PNG, JPEG, GIF, WebP, BMP) on the page.

**Pictures.** Drag the round handle to turn, a corner to resize. The panel takes rotations down to 0.01°.

**Pages.** Drop PDFs between the pages in the list on the left to insert them. A right-click adds an empty page or removes one.

**Side panels.** « and » fold them away. The app remembers that for the right one; the page list comes back with the next file.

**Printing** opens the macOS dialog. Pages are centered on the paper and only made smaller if they do not fit.

**Saving** writes PDF 1.7, or 2.0 if the file was 2.0 before.

**Window.** Dragging it to the top of the screen makes it fill the screen; dragging it away brings the old size back.

</details>

## Shortcuts

| Keys | |
|---|---|
| <kbd>⌘</kbd> <kbd>O</kbd> | Open |
| <kbd>⌘</kbd> <kbd>S</kbd> / <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>S</kbd> | Save / Save as |
| <kbd>⌘</kbd> <kbd>P</kbd> | Print |
| <kbd>⌘</kbd> <kbd>Z</kbd> / <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>Z</kbd> | Undo / Redo |
| <kbd>⌘</kbd> <kbd>C</kbd> / <kbd>⌘</kbd> <kbd>V</kbd> | Copy / Paste text |
| <kbd>Enter</kbd> | Edit the selected text, or finish typing |
| <kbd>⇧</kbd> <kbd>Enter</kbd> | New line while typing |
| <kbd>Esc</kbd> | Discard what was typed |
| <kbd>Delete</kbd> | Delete the selected text, picture or pages |
| Arrow keys | Move by 1 pt (<kbd>⇧</kbd> 10 pt, <kbd>Alt</kbd> 0.1 pt) |
| <kbd>Alt</kbd> while dragging | Ten times slower, for fine work |
| <kbd>⇧</kbd> while dragging | Turn in 15° steps, or move along one axis |
| Pinch or <kbd>⌘</kbd> scroll | Zoom |

<kbd>Ctrl</kbd> instead of <kbd>⌘</kbd> also works for copy, paste and print.

## Install

Download the .dmg from the [latest release](../../releases/latest), open it and drag the editor into the Applications folder.
It needs macOS 13 or newer and a Mac with Apple Silicon.

The app is not signed by Apple, so macOS blocks it the first time. Open it once, then go to
**System Settings → Privacy & Security** and click **Open Anyway**.

Once a day the editor asks GitHub for a newer version and offers the download. It sends nothing about your files, and the
start screen has a switch to turn this off.

## Build

You need [Rust](https://rustup.rs). On a Mac with Apple Silicon it works right away:

```sh
./bundle-macos.sh           # builds "dist/PDF Editor.app" and a .dmg to pass on
cargo run --release         # or run it directly
cargo test                  # core and interface tests
cargo clippy --all-targets  # linter, rules are in Cargo.toml
```

`vendor/pdfium` contains PDFium (build 8218, Apple Silicon) from
[bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries). On another platform, replace it with the
matching download.

## How it works

PDFium draws the pages but never edits them: its own editing functions lose gradients, clips and shadows when saving.
Instead, [`src/edit.rs`](src/edit.rs) replaces just the drawing commands of the element you change and leaves every other
byte of the page alone. [`src/lib.rs`](src/lib.rs) has an overview of the modules.

## License

[Apache 2.0](LICENSE). Whoever passes the editor on, changed or not, has to include the [NOTICE](NOTICE) file.

PDFium and the Adobe Glyph List keep their own licenses, see `vendor/pdfium/LICENSE`,
`vendor/pdfium/licenses` and the top of `assets/glyphlist.txt`. The finished app contains these and the licenses of all
Rust libraries in `Contents/Resources/Licenses`, collected by [`licenses.py`](licenses.py).
