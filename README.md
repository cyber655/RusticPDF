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
<b>Windows: <a href="#windows">Install with one command</a></b><br>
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
- **Links**: make one of text, a picture or any area, to a website, a mail address or a page. Change or remove those that are there.
- **Forms**: fill in fields, tick boxes and choose from lists.
- **Handwriting**: sign a page, or write on it with the mouse or a pen.
- **Black out**: removes text, parts of pictures and what was filled in from the file for good, instead of just covering them.
- **Passwords**: open protected PDFs, and add, change or remove a password. The file is encrypted with AES-256.
- **Private**: your files never leave your computer. Scripts in PDFs do not run, and deleted pages do not stay hidden in the file.
- **Read**: a mode in which nothing changes by accident. Links open with a click, and text can be marked and copied.
- **Search**: find text in the whole file, with a list of all places or pages. Or list all links.
- **Pages**: reorder, turn, add or delete them, or drop in other PDFs.
- **Tabs**: open several PDFs in one window, each with its own changes and zoom.
- **Copy and paste**: text keeps its original look, or matches the page if you prefer. Pages, pictures and shapes can be
  copied, too, also from one PDF to another.
- **New documents**: start with an empty page, or with pages copied from another PDF.
- **History**: undo everything, or jump back to an earlier change.
- **Smaller files**: choose how sharp pictures and scans stay when you save a copy.
- **Print**, even before you save.

The [guide](docs/guide.md) explains everything and lists the keyboard shortcuts.

## Install

Paste the command into the **Terminal**. It works on macOS 13 or newer with an M chip, and on Windows 10 and 11.

### Mac

```sh
brew install cyber655/tap/rusticpdf
```

Without [Homebrew](https://brew.sh):

```sh
curl -fsSL https://raw.githubusercontent.com/cyber655/rusticpdf/main/install-macos.sh | sh
```

### Windows

```sh
powershell -c "irm https://github.com/cyber655/rusticpdf/raw/main/install-windows.ps1 | iex"
```

Coming soon: `winget install cyber655.RusticPDF`

### Linux

Download the [latest release](https://github.com/cyber655/rusticpdf/releases/latest): `.deb` for Ubuntu, Debian and Mint, `.tar.gz`
for [others](docs/development.md#supported-systems).

<details>
<summary><b>Download for Mac and Windows</b></summary>
<br>

Take the `.dmg` or `setup.exe` from the [latest release](https://github.com/cyber655/rusticpdf/releases/latest), or the `.zip` to use
the editor on Windows without installing it. Your system may warn you, because the editor is not signed:

- **Mac**: System Settings → Privacy & Security → **Open Anyway**
- **Windows**: More info → **Run anyway**
- **Edge**: … → Keep → Show more → **Keep anyway**

Files with `arm64` are for ARM processors and Macs, those with `x64` for Intel and AMD.

</details>

### Updates

The editor tells you about new versions. On a Mac and on Windows, one click installs them. On Linux, and if you use the `.zip`
on Windows, download it again.
The daily check sends nothing about your files, and you can turn it off in the settings.

### Uninstall

On Windows, you are asked whether to remove your settings and the list of recent files, too. Elsewhere they stay, unless you remove
them:

- **Mac**: `brew uninstall --zap rusticpdf`, or move the app and `~/Library/Application Support/RusticPDF` to the trash
- **Linux**: delete the folder `~/.config/RusticPDF`

## License

[Apache 2.0](LICENSE). If you pass the editor on, include the [NOTICE](NOTICE) file. The libraries and fonts in it
[keep their own licenses](docs/development.md#licenses-of-others).
