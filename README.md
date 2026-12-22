<div align="center">

<p>
<img src="assets/icon.svg" width="112" height="112" alt=""><br>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/title-dark.svg">
  <img src="assets/title-light.svg" width="240" height="34" alt="RusticPDF">
</picture><br>
<b>A simple, lightweight PDF editor written in Rust</b>
</p>

<p>
<b><a href="#mac">Mac</a>: <code>brew install cyber655/tap/rusticpdf</code></b><br>
<b><a href="#windows">Windows</a> and <a href="#linux">Linux</a>: <a href="https://github.com/cyber655/rusticpdf/releases/latest">Download the latest version</a></b>
</p>

<p>
<a href="#mac-without-homebrew">Install on a Mac without Homebrew</a> · <a href="#windows">Which file do I need?</a> · <a href="https://github.com/cyber655/rusticpdf/releases">All versions</a>
</p>

[Features](#features) · [Install](#install) · [Shortcuts](#shortcuts) · [Build](#build) · [How it works](#how-it-works) · [License](#license)

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshot-dark.png">
  <img src="assets/screenshot-light.png" width="900" alt="The editor with an open PDF: pages on the left, a selected paragraph in the middle, its settings on the right">
</picture>
</p>

<a href="https://www.detailed-charts.com/"><img src="assets/detailed-charts.svg" width="20" height="23" align="absmiddle" alt=""></a>
By the makers of **[detailed-charts.com](https://www.detailed-charts.com/)**:<br>
Interactive, detailed quarterly charts of listed companies: revenue by segment and more.

</div>

## Features

- **Text**: double-click and type. Move, turn, resize, recolor or delete it by paragraph, line, word or single letter.
- **Text boxes**: pull the left or right side to change where the lines break, or a corner to resize the letters.
- **Room for more**: when text gets longer, everything below moves down, onto a new page if needed.
- **Pictures**: add, move, turn and resize them, with the mouse or with exact numbers.
- **Lines and boxes**: pull them longer or larger, move them, change color and thickness, or delete them.
- **Pages**: drop in other PDFs, drag pages to reorder them, add empty ones, delete what you don't need.
- **History**: undo everything, or jump back to any of the last 200 changes.
- **Print**, including changes you have not saved yet.
- **Every PDF version** from 1.0 to 2.0 can be opened and edited.

<details>
<summary><b>The details</b></summary>

<br>

**Typing.** A box shows the width of the text: a line that gets too long continues on the next one. Selected by paragraph
(the default), the whole paragraph is one text box, and words also move up again when there is room.

**Text boxes.** Pull the left or right side of the frame to make a text narrower or wider, and a corner to make the letters
larger or smaller. The panel takes an exact font size. The width stays after saving. A click on the empty space beside a
line selects its text, too.

**Lists** are one text, too: every item wraps on its own, and the items below move along with their bullets.
<kbd>Shift</kbd> <kbd>Enter</kbd> starts a new item with the same bullet or the next number.

**New lines** typed with <kbd>Shift</kbd> <kbd>Enter</kbd> stay part of the paragraph, also after saving.

**Line spacing** of a paragraph is set in the panel on the right, from 0.7 to 2.5. What is below makes way.

**Making room** moves text, pictures, lines, boxes and links. Large gaps are used up first, and footers stay. What no longer
fits goes to a new page right after this one. A box or table frame *around* the text does not grow with it.
“Move what is below down” in the panel on the right turns this off.

**Copy and paste** also works with a right-click. It copies the marked text, or else the selected paragraph, line or word.
Pasting puts text where the pointer is: into the text there, or as new text.

**Adding.** “Add” in the toolbar puts new text (click where it should start) or a picture (PNG, JPEG, GIF, WebP, BMP) on the page.

**Lining up with the page before.** New text, and text you drag, snaps to the left edges of the text on the previous page and
to the place of the last text there. In that place, new text also gets its font, size and color. On an empty page, it looks
like the text at the end of the page before, wherever it is. Text you drag also snaps with its right edge. The sides of a
text box snap to other text on the same page, too. Hold <kbd>Alt</kbd> to place it freely.

**Pictures.** Drag the round handle to turn, a corner to resize. The panel takes rotations down to 0.01°.

**Lines and boxes.** Click one where there is no text. Pull a line at its ends and a box at its sides or corners; the lines
keep their thickness. A box made of separate lines is selected as a whole, the lines of a table one by one.

**Pages.** Drop PDFs between the pages in the list on the left to insert them. A right-click adds an empty page or removes one.

**Side panels.** « and » fold them away. The app remembers that for the right one; the page list comes back with the next file.

**Printing** opens the macOS dialog with a preview. Pages are centered on the paper in original size and only made smaller if
they do not fit. On Windows and Linux, a copy opens in your PDF viewer, where you can print it.

**Saving** writes PDF 1.7, or 2.0 if the file was 2.0 before.

**Window** (macOS). Dragging it to the top of the screen makes it fill the screen; dragging it away brings the old size back.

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
| <kbd>Delete</kbd> | Delete the selected text, picture, shape or pages |
| Arrow keys | Move by 1 pt (<kbd>⇧</kbd> 10 pt, <kbd>Alt</kbd> 0.1 pt) |
| <kbd>Alt</kbd> while dragging | Ten times slower, for fine work |
| <kbd>⇧</kbd> while dragging | Turn in 15° steps, or move along one axis |
| Pinch or <kbd>⌘</kbd> scroll | Zoom |

On Windows and Linux, use <kbd>Ctrl</kbd> instead of <kbd>⌘</kbd>. On a Mac, <kbd>Ctrl</kbd> also works for copy, paste and print.

## Install

### Mac

For macOS 13 or newer and Apple Silicon (M1 or newer). With [Homebrew](https://brew.sh), enter this in the **Terminal**:

```sh
brew install cyber655/tap/rusticpdf
```

The editor then opens right away, without a security warning. `brew upgrade rusticpdf` updates it later.

#### Mac without Homebrew

This command in the **Terminal** puts the latest version into the Applications folder, also without a warning. Run it again to update:

```sh
curl -fsSL https://raw.githubusercontent.com/cyber655/rusticpdf/main/install-macos.sh | sh
```

Without the Terminal, download `macos-arm64.dmg` from the [latest release](https://github.com/cyber655/rusticpdf/releases/latest),
open it and drag the editor into the Applications folder. macOS blocks it the first time: go to
**System Settings → Privacy & Security** and click **Open Anyway**.

The editor is not signed by Apple, and macOS blocks such apps when they are marked as downloaded. Browsers set that mark. The
[Homebrew cask](https://github.com/cyber655/homebrew-tap) removes it, and [`install-macos.sh`](install-macos.sh) never sets it.

### Windows

For Windows 10 or 11. Download the installer from the [latest release](https://github.com/cyber655/rusticpdf/releases/latest),
open it and follow the steps. It needs no administrator.

| | Most computers | ARM, such as Snapdragon laptops |
|---|---|---|
| Installer | `windows-x64-setup.exe` | `windows-arm64-setup.exe` |
| Without installing: unpack it and start `RusticPDF.exe` | `windows-x64.zip` | `windows-arm64.zip` |

The editor is not signed, so Windows may show a blue window the first time. Click **More info**, then **Run anyway**.

To open PDFs with the editor, right-click one and choose **Open with**. The installer adds it there.

### Linux

Download the file from the [latest release](https://github.com/cyber655/rusticpdf/releases/latest):

| | Most computers | ARM | Then |
|---|---|---|---|
| Ubuntu 22.04 or newer, Debian, Mint | `linux-x64.deb` | `linux-arm64.deb` | Open it with the app center, or run `sudo apt install ./RusticPDF-….deb` |
| [Others](#compatibility) | `linux-x64.tar.gz` | `linux-arm64.tar.gz` | Unpack it and start `rusticpdf` |

### Updates

Once a day the editor asks GitHub for a newer version and offers the download. It sends nothing about your files, and the
menu **Settings** has a switch to turn this off. To look right away, choose **Check for Updates…** in the
menu **RusticPDF** on a Mac, or **Help** elsewhere.

### Compatibility

| | Intel / AMD (x64) | ARM (arm64) |
|---|---|---|
| **macOS** 13 or newer | No | Yes: all Macs with an M chip (M1, M2, M3, M4 and newer) |
| **Windows** 10 or 11 | Yes | Yes, such as Snapdragon laptops |
| **Ubuntu** 22.04 or newer | Yes | Yes |
| **Other Linux** with glibc 2.35 or newer, such as Debian 12, Linux Mint 21 or Fedora 36 | Yes | Yes |

Linux needs a desktop with X11 or Wayland. Systems without glibc, such as Alpine, and 32-bit systems are not supported.
The automatic tests run on macOS 15, Windows Server 2022 (x64), Windows 11 (ARM), Ubuntu 22.04 and Ubuntu 26.04.

## Build

You need [Rust](https://rustup.rs), and Python for the bundle scripts. On Windows, use Git Bash, and
[Inno Setup](https://jrsoftware.org/isdl.php) if you want the installer.

```sh
./fetch-pdfium.sh           # only on Windows and Linux: downloads PDFium
cargo run --release         # run it directly
cargo test                  # core and interface tests
cargo clippy --all-targets  # linter, rules are in Cargo.toml
./bundle-macos.sh           # builds the .app and .dmg into "dist"
./bundle.sh                 # the same for Windows (.zip, installer) and Linux (.tar.gz, .deb)
```

`vendor/pdfium` contains PDFium (build 8218, Apple Silicon) from
[bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries).

[GitHub Actions](.github/workflows/build.yml) tests and builds all systems. It only starts by hand, under
**Actions → Build → Run workflow**. For a new release, run `./bump-version.sh`: it raises the version and shows the commands
that push it with its tag, such as `v0.2.0`. Then run the workflow on that tag instead of `main`, and publish the draft that
appears under Releases. [Another workflow](.github/workflows/homebrew.yml) then brings it to Homebrew, by updating the cask in
[homebrew-tap](https://github.com/cyber655/homebrew-tap).

## How it works

PDFium draws the pages but never edits them: its own editing functions lose gradients, clips and shadows when saving.
Instead, [`src/edit.rs`](src/edit.rs) replaces just the drawing commands of the element you change and leaves every other
byte of the page alone. [`src/lib.rs`](src/lib.rs) has an overview of the modules.

## License

[Apache 2.0](LICENSE). Whoever passes the editor on, changed or not, has to include the [NOTICE](NOTICE) file.

PDFium and the Adobe Glyph List keep their own licenses, see `vendor/pdfium/LICENSE`,
`vendor/pdfium/licenses` and the top of `assets/glyphlist.txt`. The finished app contains these and the licenses of all
Rust libraries in the folder `Licenses` (on a Mac inside the app, in `Contents/Resources`), collected by [`licenses.py`](licenses.py).
