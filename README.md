<div align="center">

<p>
<img src="assets/icon.svg" width="112" height="112" alt=""><br>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/title-dark.svg">
  <img src="assets/title-light.svg" width="240" height="34" alt="RusticPDF">
</picture><br>
<b>A fast, simple, lightweight PDF editor written in Rust</b>
</p>

<p>
<b>Mac: <code>brew install cyber655/tap/rusticpdf</code></b><br>
<b>Windows: <a href="#windows">Install it with one command</a></b> (WinGet is coming soon)<br>
<b>Linux: <a href="https://github.com/cyber655/rusticpdf/releases/latest">Download the latest version</a></b>
</p>

[Features](#features) · [Install](#install)

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshot-dark.png">
  <img src="assets/screenshot-light.png" width="900" alt="The editor with three PDFs in tabs: pages on the left, a selected paragraph in the middle, its settings on the right">
</picture>
</p>

<a href="https://www.detailed-charts.com/"><img src="assets/detailed-charts.svg" width="20" height="23" align="absmiddle" alt=""></a>
By the makers of **[detailed-charts.com](https://www.detailed-charts.com/)**:<br>
Interactive, detailed quarterly charts of listed companies: revenue by segment and more.

</div>

## Features

- **Fast**: a native app written in Rust, without a browser inside.
- **Edit text**: double-click and type. What is below moves down when the text gets longer.
- **Lists**: a new line gets its bullet or the next number by itself.
- **Style text**: change its font, size and color, or move it.
- **Scans (OCR)**: turn them into real text that can be edited and searched, on request without the background of the scan.
  Nothing leaves your computer.
- **Mark text**: highlight it in four colors, or strike it through.
- **Pictures**: add, move and resize them. Copy one in Word or another program and paste it right onto the page.
- **Select an area**: hold Shift and drag over the page. Text, pictures and shapes in there can be moved, turned, resized,
  copied or deleted together.
- **Turn precisely**: text and pictures, with the mouse or to an exact angle, down to 0.01°. For example to straighten a scan.
- **Lines, arrows and boxes**: draw new ones, or move, resize, recolor or delete them.
- **Forms**: fill in fields, tick boxes and choose from lists.
- **Handwriting**: sign a page, or write on it with the mouse or a pen.
- **Black out**: removes text, parts of pictures and what was filled in from the file for good, instead of just covering them.
- **Passwords**: open protected PDFs, and add, change or remove a password. The file is encrypted with AES-256.
- **Private**: your files never leave your computer. Scripts in PDFs do not run, and deleted pages do not stay hidden in the file.
- **Search**: find text in the whole file, with a list of all places or pages.
- **Pages**: reorder, turn, add or delete them, or drop in other PDFs.
- **Tabs**: open several PDFs in one window, each with its own changes and zoom.
- **Copy and paste**: text keeps its original look, or matches the page if you prefer. Pages, pictures and shapes can be
  copied, too, also from one PDF to another.
- **New documents**: start with an empty page.
- **History**: undo everything, or jump back to an earlier change.
- **Smaller files**: choose how sharp pictures and scans stay when you save a copy.
- **Print**, even before you save.

The [guide](docs/guide.md) explains everything and lists the keyboard shortcuts.

## Install

### Mac

You need macOS 13 and an M1 chip, or newer. Enter this in the **Terminal**, with [Homebrew](https://brew.sh):

```sh
brew install cyber655/tap/rusticpdf
```

Or without Homebrew:

```sh
curl -fsSL https://raw.githubusercontent.com/cyber655/rusticpdf/main/install-macos.sh | sh
```

You can also download the `.dmg` from the [latest release](https://github.com/cyber655/rusticpdf/releases/latest). macOS then
blocks the editor the first time: click **Open Anyway** under **System Settings → Privacy & Security**.

### Windows

You need Windows 10 or 11. Enter this in the **Terminal** or the **Command Prompt**:

```sh
powershell -c "irm https://raw.githubusercontent.com/cyber655/rusticpdf/main/install-windows.ps1 | iex"
```

**Coming soon:** `winget install cyber655.RusticPDF`. This does not work yet, because Microsoft is still checking the editor.

Or download `windows-x64-setup.exe` from the [latest release](https://github.com/cyber655/rusticpdf/releases/latest) and open
it. The file is not signed and still new, so there may be two warnings:

- **Edge** says that it “isn't commonly downloaded”: choose **Keep** in the menu **…** next to it, then **Show more** and
  **Keep anyway**.
- **“Windows protected your PC”**: click **More info**, then **Run anyway**.

To use the editor without installing it, take the `.zip`.

### Linux

Download the file from the [latest release](https://github.com/cyber655/rusticpdf/releases/latest):

- **Ubuntu, Debian, Mint**: open `linux-x64.deb` with the app center. Ubuntu warns about apps that are not from its own store
  and asks you to confirm.
- **Others**: unpack `linux-x64.tar.gz` and start `rusticpdf`.

On Windows and Linux computers with an ARM processor, take the file with `arm64` instead of `x64`. Older systems may not work:
see [supported systems](docs/development.md#supported-systems).

### Updates

The editor looks for a new version once a day and tells you about it. It sends nothing about your files, and you can turn
this off under **Settings…**, on a Mac in the menu **RusticPDF**, elsewhere in the menu **File**. On a Mac, one click installs
it. Or enter `brew upgrade rusticpdf`, if you use Homebrew.
On Windows, quit the editor and enter the [command from above](#windows) again.

## License

[Apache 2.0](LICENSE). If you pass the editor on, include the [NOTICE](NOTICE) file. The libraries and fonts in it
[keep their own licenses](docs/development.md#licenses-of-others).
