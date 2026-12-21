#!/bin/bash
# Downloads PDFium for Windows or Linux into vendor/pdfium-<system>-<processor>.
# The one for Macs with Apple Silicon is part of this repository.
set -euo pipefail
cd "$(dirname "$0")"
build=8218 # the same as in vendor/pdfium/VERSION
case "$(rustc -vV | sed -n 's/^host: //p')" in
  x86_64-pc-windows-*)
    folder=windows-x86_64 name=win-x64
    sum=b2618ee0062c49b784d42457f8ec9a7fa600f2068f3a3da29abed81966eae6ec ;;
  aarch64-pc-windows-*)
    folder=windows-aarch64 name=win-arm64
    sum=72514821b33ee659bbd7715ccfdd8764130045255a3220bf3081b2181d9a16de ;;
  x86_64-*-linux-gnu)
    folder=linux-x86_64 name=linux-x64
    sum=56a043d7a70a28d990a6dad6a72c84f7587d41c5ed763c830da58e06e3fcbc3b ;;
  aarch64-*-linux-gnu)
    folder=linux-aarch64 name=linux-arm64
    sum=5acb4dcb2110d5e9fbaea2c8ce2b604418e3ad3a2ca56802a880ae47856d3f4a ;;
  aarch64-apple-darwin) echo "PDFium is already in vendor/pdfium"; exit ;;
  *) echo "No PDFium known for this computer" >&2; exit 1 ;;
esac
to=vendor/pdfium-$folder
if [ ! -d "$to" ]; then
  new=$to.new
  rm -rf "$new"
  mkdir -p "$new"
  curl -fsSL --retry 3 -o "$new/pdfium.tgz" \
    "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F$build/pdfium-$name.tgz"
  # Only exactly the file this was tested with.
  echo "$sum *$new/pdfium.tgz" | { sha256sum -c - 2>/dev/null || shasum -a 256 -c -; } >&2
  tar xzf "$new/pdfium.tgz" -C "$new"
  rm "$new/pdfium.tgz"
  mv "$new" "$to"
fi
echo "$to"
