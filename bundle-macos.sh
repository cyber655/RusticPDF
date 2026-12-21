#!/bin/sh
# Builds "dist/PDF Editor.app", which runs without Rust or this folder.
set -eu
cd "$(dirname "$0")"
PATH="$HOME/.cargo/bin:$PATH"
cargo build --release
# Built next to the old one and swapped in, because overwriting an app that is
# still open would crash it.
final="dist/PDF Editor.app"
app="dist/new/PDF Editor.app"
rm -rf dist/new
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources"
cp target/release/pdf-editor "$app/Contents/MacOS/pdf-editor"
cp vendor/pdfium/lib/libpdfium.dylib "$app/Contents/Frameworks/"
cp vendor/pdfium/LICENSE "$app/Contents/Resources/PDFium-LICENSE.txt"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>PDF Editor</string>
<key>CFBundleIdentifier</key><string>local.pdf-editor</string>
<key>CFBundleExecutable</key><string>pdf-editor</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign - "$app/Contents/Frameworks/libpdfium.dylib"
codesign --force --sign - "$app"
rm -rf "$final"
mv "$app" "$final"
rmdir dist/new
echo "Built $final"
