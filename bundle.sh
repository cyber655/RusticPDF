#!/bin/bash
# Builds the editor for Windows (.zip, and an installer where Inno Setup exists)
# or Linux (.tar.gz, and .deb where dpkg-deb exists, as on Ubuntu) into "dist",
# on that system. On Windows, run it in Git Bash. For macOS there is
# bundle-macos.sh.
set -euo pipefail
cd "$(dirname "$0")"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
./fetch-ocr.sh
pdfium=$(./fetch-pdfium.sh)
case "$pdfium" in
  *-x86_64) processor=x64 ;;
  *-aarch64) processor=arm64 ;;
  *) echo "Use bundle-macos.sh on a Mac" >&2; exit 1 ;;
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
  cat > "$root/usr/share/applications/RusticPDF.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=RusticPDF
GenericName=PDF Editor
GenericName[de]=PDF-Editor
Comment=Edit text, pictures and pages directly in the PDF
Comment[de]=Text, Bilder und Seiten direkt im PDF bearbeiten
Exec=rusticpdf %f
Icon=rusticpdf
Terminal=false
Categories=Office;
MimeType=application/pdf;
StartupWMClass=RusticPDF
DESKTOP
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

# Prints where the compiler of Inno Setup is. Its installer does not add it to
# the PATH.
find_inno_setup() {
  local file
  command -v iscc && return
  for file in "/c/Program Files"*"/Inno Setup "*/ISCC.exe "$(cygpath "${LOCALAPPDATA:-}")/Programs/Inno Setup "*/ISCC.exe; do
    if [ -f "$file" ]; then
      echo "$file"
      return
    fi
  done
  return 1
}

# Makes an installer out of the folder $app, see bundle-windows.iss.
build_setup() {
  # Otherwise Git Bash takes the options for paths and changes them.
  MSYS2_ARG_CONV_EXCL='*' "$inno_setup" /Qp "/DVersion=$version" "/DProcessor=$processor" \
    "/DApp=$app" "/DName=$1" bundle-windows.iss
}

cargo build --release --locked
python=$(command -v python3 || command -v python)
rm -rf dist/new
app="dist/new/RusticPDF"
mkdir -p "$app"
"$python" licenses.py "$app/Licenses" "$pdfium"
cp LICENSE NOTICE "$app/"
case "$pdfium" in
  *windows*)
    cp target/release/rusticpdf.exe "$app/RusticPDF.exe"
    cp "$pdfium/bin/pdfium.dll" "$app/"
    out="RusticPDF-$version-windows-$processor.zip"
    rm -f "dist/$out"
    (cd dist/new && "$python" -m zipfile -c "../$out" "RusticPDF")
    if inno_setup=$(find_inno_setup); then
      build_setup "${out%.zip}-setup"
      echo "Built dist/${out%.zip}-setup.exe"
    else
      echo "No installer: Inno Setup is not installed (https://jrsoftware.org/isdl.php)" >&2
    fi ;;
  *linux*)
    cp target/release/rusticpdf assets/icon.png "$app/"
    cp "$pdfium/lib/libpdfium.so" "$app/"
    out="RusticPDF-$version-linux-$processor.tar.gz"
    tar czf "dist/$out" -C dist/new "RusticPDF"
    if command -v dpkg-deb > /dev/null; then
      build_deb "dist/${out%.tar.gz}.deb"
      echo "Built dist/${out%.tar.gz}.deb"
    fi ;;
esac
rm -rf dist/new
echo "Built dist/$out"
