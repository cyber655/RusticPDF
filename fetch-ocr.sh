#!/bin/bash
# Downloads the models that recognize text in scans into assets/ocr. In this
# repository, every new version of them would stay forever.
#
# For a newer version, change the revision and the checksums here, and the version
# in assets/ocr/LICENSE.txt. The letters in assets/ocr/letters.txt have to match:
# they are the list "base" in onnx/vocabs.json, one per line.
set -euo pipefail
cd "$(dirname "$0")/assets/ocr"
revision=62cdc1b3e666d80e03c27183315808670ab22a9c # version 2.0.0

# Whether a file is exactly the one this was tested with.
is_right() {
  [ -f "$1" ] && echo "$2 *$1" | { sha256sum -c - 2>/dev/null || shasum -a 256 -c - 2>/dev/null; } >/dev/null
}

fetch() {
  local name=$1 to=$2 sum=$3
  if is_right "$to" "$sum"; then return; fi
  curl -fsSL --retry 3 -o "$to.new" "https://huggingface.co/PleIAs/Pleias-OCR/resolve/$revision/onnx/$name"
  if ! is_right "$to.new" "$sum"; then
    rm -f "$to.new"
    echo "Did not get the expected file for $name" >&2
    exit 1
  fi
  mv "$to.new" "$to"
}

fetch det.onnx lines.onnx 99f7fac15b80f93a7baa1116d0f95dc4a11376747afd24459e7418e6850bfa63
fetch rec_base.onnx letters.onnx 9497f6f647c9c6e4e16ab635427a2675e419dacdb9fca310cc9860aadfa72a9e
