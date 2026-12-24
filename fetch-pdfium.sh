#!/bin/bash
# Downloads PDFium for Windows or Linux into vendor/pdfium-<system>-<processor>.
# The one for Macs with Apple Silicon is part of this repository.
set -euo pipefail
cd "$(dirname "$0")"
build=8230 # the same as in vendor/pdfium/VERSION
case "$(rustc -vV | sed -n 's/^host: //p')" in
  x86_64-pc-windows-*)
    folder=windows-x86_64 name=win-x64
    sum=87e9e231c61305fb571cd18e2fa19f9d95a2f3604bd2214a82153da9bfaebdfa ;;
  aarch64-pc-windows-*)
    folder=windows-aarch64 name=win-arm64
    sum=30d2aa5c8f29a75bb3cb4c722c41231b4c81eb0712125f1fc36a19d08e6d5fe9 ;;
  x86_64-*-linux-gnu)
    folder=linux-x86_64 name=linux-x64
    sum=c6574db9540041abed514ec5ab51a764a281b9c36bee764b81397ac39ead63a8 ;;
  aarch64-*-linux-gnu)
    folder=linux-aarch64 name=linux-arm64
    sum=2aa7b6864f8640a3d529ccbb9658c57c43a95eb311e0e6eafcf663dd44ae5842 ;;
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
