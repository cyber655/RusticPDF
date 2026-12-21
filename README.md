# PDF Editor

Simple lightweight PDF editor.

- **Text**: click to select, double-click (or Enter) to change it in place. Select by line, word or single letter.
  Move, turn, resize, recolor or delete it.
- **Pictures**: drag to move, drag the round handle to turn, drag a corner to resize. The panel on the right takes
  exact numbers (rotation down to 0.01°); » folds it away, and the app remembers that.
- **Pages**: drop PDFs between the pages in the list on the left to insert them. Drag pages to reorder, Delete or a right-click
  removes them. « folds the list away until the next file is opened.
- **Print** with ⌘P (or Ctrl+P): the macOS dialog with a preview. Pages are centered on the paper in original size and
  only made smaller if they do not fit. Changes that are not saved yet are printed, too.
- **Save** with ⌘S, **Save as** with ⇧⌘S. Everything can be undone with ⌘Z.

| While dragging | |
|---|---|
| Alt | ten times slower, for fine work |
| Shift | turn in 15° steps / move along one axis |

Arrow keys move the selection by 1 pt (Shift: 10 pt, Alt: 0.1 pt). Pinch or ⌘-scroll zooms.

## Build

    ./bundle-macos.sh          # builds "dist/PDF Editor.app"
    cargo run --release        # or run directly
    cargo test                 # core and interface tests

`vendor/pdfium` contains PDFium (build 8218, Apple Silicon) from
[bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries). On another platform, replace it with the
matching download.

## How it works

PDFium draws the pages but never edits them: its own editing functions lose gradients, clips and shadows when saving.
Instead, `src/edit.rs` replaces just the drawing commands of the element you change and leaves every other byte of the
page alone. `src/lib.rs` has an overview of the modules.

## License

[MIT](LICENSE). PDFium and the Adobe Glyph List keep their own licenses, see `vendor/pdfium/LICENSE`,
`vendor/pdfium/licenses` and the top of `assets/glyphlist.txt`.
