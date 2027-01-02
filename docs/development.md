# Development

How the editor is built and released. [Back to the overview](../README.md)

## Build

You need [Rust](https://rustup.rs), and Python for the bundle scripts. On Windows, everything works in PowerShell. If you
want the installer, you also need [Inno Setup](https://jrsoftware.org/isdl.php) 6.7 or newer there.

```sh
./fetch-ocr.sh              # downloads the models that recognize text in scans
./fetch-pdfium.sh           # only on Linux: downloads PDFium
cargo run --release         # run it directly
cargo test                  # core and interface tests
cargo clippy --all-targets  # linter, rules are in Cargo.toml
./bundle-macos.sh           # builds the .app and .dmg into "dist"
./bundle.sh                 # the same for Linux (.tar.gz, .deb)
```

On Windows, these replace the scripts. They work with Intel, AMD and ARM processors:

```powershell
powershell -ExecutionPolicy Bypass -File fetch-windows.ps1   # downloads PDFium and the models
powershell -ExecutionPolicy Bypass -File bundle-windows.ps1  # builds the .zip and the installer into "dist"
```

`vendor/pdfium` contains PDFium (build 8230, Apple Silicon) from
[bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries).

[GitHub Actions](../.github/workflows/deploy.yml) tests and builds all systems. It only starts by hand, under **Actions →
Deploy → Run workflow**. For a new release, run `./bump-version.sh` on `main`: it raises the version, commits it, pushes it
with its tag, such as `v0.2.0`, and asks whether to release it. That needs the [GitHub CLI](https://cli.github.com). The
workflow then runs on that tag and publishes the release when all tests and builds have worked. [Another
workflow](../.github/workflows/homebrew.yml) then brings it to Homebrew, by updating the cask in
[homebrew-tap](https://github.com/cyber655/homebrew-tap). [A third one](../.github/workflows/winget.yml) suggests it to
[WinGet](https://github.com/microsoft/winget-pkgs), where Microsoft checks it first. It needs the secret `WINGET_TOKEN`: a
classic GitHub token with the scope `public_repo`.

## How it works

PDFium draws the pages but never edits them: its own editing functions lose gradients, clips and shadows when saving.
Instead, [`src/edit.rs`](../src/edit.rs) replaces just the drawing commands of the element you change and leaves every other
byte of the page alone. [`src/lib.rs`](../src/lib.rs) has an overview of the modules.

Two small models of [Pleias-OCR](https://huggingface.co/PleIAs/Pleias-OCR) recognize the text in scans, see
[`src/ocr.rs`](../src/ocr.rs). Words in which they are not sure of every letter are read once more by a larger and much slower
model of [OpenOCRv2](https://huggingface.co/Yesianrohn/OpenOCRv2-CPU), see [`src/ocr/again.rs`](../src/ocr/again.rs). All three
are downloaded once for the build and become a part of the program, so the finished app downloads and sends nothing.

## Supported systems

| | Intel / AMD (x64) | ARM (arm64) |
|---|---|---|
| **macOS** 13 or newer | No | Yes: all Macs with an M chip (M1, M2, M3, M4 and newer) |
| **Windows** 10 or 11 | Yes | Yes, such as Snapdragon laptops |
| **Ubuntu** 22.04 or newer | Yes | Yes |
| **Other Linux** with glibc 2.35 or newer, such as Debian 12, Linux Mint 21 or Fedora 36 | Yes | Yes |

Linux needs a desktop with X11 or Wayland. Systems without glibc, such as Alpine, and 32-bit systems are not supported.
The automatic tests run on macOS 15, Windows Server 2022 (x64), Windows 11 (ARM), Ubuntu 22.04 and Ubuntu 26.04.

## Installing on a Mac

The editor is not signed by Apple, and macOS blocks such apps when they are marked as downloaded. Browsers set that mark. The
[Homebrew cask](https://github.com/cyber655/homebrew-tap) removes it, and [`install-macos.sh`](../install-macos.sh) never sets it.

## Installing on Windows

The installer is not signed, and Windows warns about such files when they are marked as downloaded and few people have them.
Browsers set that mark, [`install-windows.ps1`](../install-windows.ps1) does not. WinGet trusts the versions that Microsoft
has checked, so it installs them without this warning.

For an update, the editor downloads the installer of the new version itself, which sets no mark either. “Restart” starts it
and closes the editor. The installer waits for that, replaces the old version and opens the editor again with the same files.

## Licenses of others

PDFium, the Adobe Glyph List, the fonts, the [Phosphor](https://phosphoricons.com) icons and the models of
[Pleias-OCR](https://huggingface.co/PleIAs/Pleias-OCR) and
[OpenOCRv2](https://huggingface.co/Yesianrohn/OpenOCRv2-CPU) keep their own licenses, see `vendor/pdfium/LICENSE`,
`vendor/pdfium/licenses`, the top of `assets/glyphlist.txt`, `assets/fonts` and `assets/ocr`. The finished app contains these and the licenses of all Rust libraries in the folder `Licenses` (on a
Mac inside the app, in `Contents/Resources`), collected by [`licenses.py`](../licenses.py).

The interface is written in [Figtree](https://github.com/erikdkennedy/figtree). The other fonts are for documents, see
[`src/freefonts.rs`](../src/freefonts.rs). They are unchanged files from [Google Fonts](https://fonts.google.com),
[Inter](https://github.com/rsms/inter) and [Noto](https://github.com/notofonts/latin-greek-cyrillic). To add one, put its
files and its license into `assets/fonts` and its name into that list. The license has to allow that an app brings it, as the
SIL Open Font License does.
