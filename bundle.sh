#!/bin/bash
# Builds the editor for Linux into "dist": a .tar.gz, and a .deb where dpkg-deb
# exists, as on Ubuntu. Run it on Linux. For the other systems there are
# bundle-macos.sh and bundle-windows.ps1.
set -euo pipefail
cd "$(dirname "$0")"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
./fetch-ocr.sh
pdfium=$(./fetch-pdfium.sh)
case "$pdfium" in
  *linux-x86_64) processor=x64 ;;
  *linux-aarch64) processor=arm64 ;;
  *) echo "Use bundle-macos.sh on a Mac and bundle-windows.ps1 on Windows" >&2; exit 1 ;;
esac

# Installs the folder $app as a package for Ubuntu and Debian, with an entry in
# the menu of apps. The app finds PDFium next to itself, also through the link.
build_deb() {
  local root=dist/new/deb deb=$1 architecture=$processor
  [ "$processor" = x64 ] && architecture=amd64
  local lib=$root/usr/lib/rusticpdf doc=$root/usr/share/doc/rusticpdf icons=$root/usr/share/icons/hicolor
  mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/usr/share/applications" "$lib" "$doc" \
    "$icons/512x512/apps" "$icons/scalable/apps"
  cp "$app/rusticpdf" "$app/libpdfium.so" "$lib/"
  ln -s ../lib/rusticpdf/rusticpdf "$root/usr/bin/rusticpdf"
  cp -R "$app/Licenses" "$app/NOTICE" "$doc/"
  cp "$app/LICENSE" "$doc/copyright"
  cp assets/icon.png "$icons/512x512/apps/rusticpdf.png"
  cp assets/icon.svg "$icons/scalable/apps/rusticpdf.svg"
  # Named like the windows of the app, so that the desktop shows its icon there.
  cp assets/RusticPDF.desktop "$root/usr/share/applications/"
  # Most libraries are only loaded while running, so no tool can list them. The
  # version of libc6 is the one of Ubuntu 22.04, where releases are built. The
  # font has the character for a new line inside a paragraph.
  cat > "$root/DEBIAN/control" <<CONTROL
Package: rusticpdf
Version: $version
Architecture: $architecture
Maintainer: Tristan Ruecker
Section: editors
Priority: optional
Homepage: https://github.com/cyber655/rusticpdf
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: libc6 (>= 2.35), libgcc-s1, libdbus-1-3, libegl1, libvulkan1, libwayland-client0, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, fontconfig, fonts-dejavu-core, curl, xdg-utils
Recommends: mesa-vulkan-drivers | vulkan-driver, xdg-desktop-portal, zenity
Description: Simple, lightweight PDF editor
 Edits text, pictures and pages directly in the PDF and leaves everything
 else in the file as it is.
CONTROL
  chmod -R u=rwX,go=rX "$root"
  dpkg-deb --build --root-owner-group -Zxz "$root" "$deb"
}

cargo build --release --locked
rm -rf dist/new
app="dist/new/RusticPDF"
mkdir -p "$app"
python3 licenses.py "$app/Licenses" "$pdfium"
cp LICENSE NOTICE target/release/rusticpdf assets/icon.png "$pdfium/lib/libpdfium.so" "$app/"
out="RusticPDF-$version-linux-$processor.tar.gz"
tar czf "dist/$out" -C dist/new "RusticPDF"
if command -v dpkg-deb > /dev/null; then
  build_deb "dist/${out%.tar.gz}.deb"
  echo "Built dist/${out%.tar.gz}.deb"
fi
rm -rf dist/new
echo "Built dist/$out"
