#!/bin/sh
# Builds "dist/PDF Editor.app", which runs without Rust or this folder, and a
# .zip of it to pass on.
set -eu
cd "$(dirname "$0")"
PATH="$HOME/.cargo/bin:$PATH"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
cargo build --release
# Built next to the old one and swapped in, because overwriting an app that is
# still open would crash it.
final="dist/PDF Editor.app"
app="dist/new/PDF Editor.app"
rm -rf dist/new
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources"
cp target/release/pdf-editor "$app/Contents/MacOS/pdf-editor"
cp vendor/pdfium/lib/libpdfium.dylib "$app/Contents/Frameworks/"
cp assets/icon.icns "$app/Contents/Resources/"
cp LICENSE NOTICE "$app/Contents/Resources/"
python3 licenses.py "$app/Contents/Resources/Licenses"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>PDF Editor</string>
<key>CFBundleIdentifier</key><string>com.detailed-charts.pdf-editor</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundleExecutable</key><string>pdf-editor</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHumanReadableCopyright</key><string>Copyright 2026 Tristan Ruecker. Apache License 2.0.</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign - "$app/Contents/Frameworks/libpdfium.dylib"
codesign --force --sign - "$app"
rm -rf "$final"
mv "$app" "$final"
rmdir dist/new
zip="dist/PDF-Editor-$version-macos-$(uname -m).zip"
rm -f "$zip"
ditto -c -k --keepParent "$final" "$zip"
echo "Built $final and $zip"
