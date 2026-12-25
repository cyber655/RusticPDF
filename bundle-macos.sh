#!/bin/sh
# Builds "dist/RusticPDF.app", which runs without Rust or this folder, and a
# .dmg to pass on: it shows the app next to the Applications folder.
set -eu
cd "$(dirname "$0")"
PATH="$HOME/.cargo/bin:$PATH"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
./fetch-ocr.sh
cargo build --release
# Built next to the old one and swapped in, because overwriting an app that is
# still open would crash it.
final="dist/RusticPDF.app"
app="dist/new/RusticPDF.app"
rm -rf dist/new dist/dmg
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources"
cp target/release/rusticpdf "$app/Contents/MacOS/rusticpdf"
cp vendor/pdfium/lib/libpdfium.dylib "$app/Contents/Frameworks/"
cp assets/icon.icns "$app/Contents/Resources/"
cp LICENSE NOTICE "$app/Contents/Resources/"
python3 licenses.py "$app/Contents/Resources/Licenses" vendor/pdfium
# Offers the app under "Open With" for PDFs. Which one opens them by default stays
# the choice of the user.
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>RusticPDF</string>
<key>CFBundleIdentifier</key><string>com.detailed-charts.rusticpdf</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundleExecutable</key><string>rusticpdf</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHumanReadableCopyright</key><string>Copyright 2026 Tristan Ruecker. Apache License 2.0.</string>
<key>NSHighResolutionCapable</key><true/>
<key>CFBundleDocumentTypes</key><array><dict>
<key>CFBundleTypeName</key><string>PDF</string>
<key>CFBundleTypeRole</key><string>Editor</string>
<key>LSHandlerRank</key><string>Alternate</string>
<key>LSItemContentTypes</key><array><string>com.adobe.pdf</string></array>
</dict></array>
</dict></plist>
PLIST
codesign --force --sign - "$app/Contents/Frameworks/libpdfium.dylib"
codesign --force --sign - "$app"
rm -rf "$final"
mv "$app" "$final"
rmdir dist/new
dmg="dist/RusticPDF-$version-macos-$(uname -m).dmg"
mkdir dist/dmg
ditto "$final" "dist/dmg/RusticPDF.app"
ln -s /Applications dist/dmg/Applications
hdiutil create -quiet -ov -volname "RusticPDF" -srcfolder dist/dmg -format UDZO "$dmg"
rm -rf dist/dmg
echo "Built $final and $dmg"
