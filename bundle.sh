#!/bin/bash
# Builds the editor for Windows (.zip) or Linux (.tar.gz) into "dist", on that
# system. On Windows, run it in Git Bash. For macOS there is bundle-macos.sh.
set -euo pipefail
cd "$(dirname "$0")"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
pdfium=$(./fetch-pdfium.sh)
case "$pdfium" in
  *-x86_64) processor=x64 ;;
  *-aarch64) processor=arm64 ;;
  *) echo "Use bundle-macos.sh on a Mac" >&2; exit 1 ;;
esac
cargo build --release --locked
python=$(command -v python3 || command -v python)
rm -rf dist/new
app="dist/new/PDF Editor"
mkdir -p "$app"
"$python" licenses.py "$app/Licenses" "$pdfium"
cp LICENSE NOTICE "$app/"
case "$pdfium" in
  *windows*)
    cp target/release/pdf-editor.exe "$app/PDF Editor.exe"
    cp "$pdfium/bin/pdfium.dll" "$app/"
    out="PDF-Editor-$version-windows-$processor.zip"
    rm -f "dist/$out"
    (cd dist/new && "$python" -m zipfile -c "../$out" "PDF Editor") ;;
  *linux*)
    cp target/release/pdf-editor assets/icon.png "$app/"
    cp "$pdfium/lib/libpdfium.so" "$app/"
    out="PDF-Editor-$version-linux-$processor.tar.gz"
    tar czf "dist/$out" -C dist/new "PDF Editor" ;;
esac
rm -rf dist/new
echo "Built dist/$out"
