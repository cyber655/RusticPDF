#!/bin/bash
# Downloads the models that recognize text in scans into assets/ocr. In this
# repository, every new version of them would stay forever.
#
# For a newer version, change the revision in the address and the checksums here, and
# the version in assets/ocr/LICENSE.txt. The letters have to match, one per line: those
# in assets/ocr/letters.txt are the list "base" in onnx/vocabs.json of Pleias-OCR, those
# in assets/ocr/letters-again.txt are the "characters" in ctc/preprocess.json of
# OpenOCRv2, without the first one.
set -euo pipefail
cd "$(dirname "$0")/assets/ocr"
# Version 2.0.0
pleias=https://huggingface.co/PleIAs/Pleias-OCR/resolve/62cdc1b3e666d80e03c27183315808670ab22a9c
openocr=https://huggingface.co/Yesianrohn/OpenOCRv2-CPU/resolve/36b196a78beb0964a2714b638598170da871249b

# Whether a file is exactly the one this was tested with.
is_right() {
  [ -f "$1" ] && echo "$2 *$1" | { sha256sum -c - 2>/dev/null || shasum -a 256 -c - 2>/dev/null; } >/dev/null
}

fetch() {
  local url=$1 to=$2 sum=$3
  if is_right "$to" "$sum"; then return; fi
  curl -fsSL --retry 3 -o "$to.new" "$url"
  if ! is_right "$to.new" "$sum"; then
    rm -f "$to.new"
    echo "Did not get the expected file from $url" >&2
    exit 1
  fi
  mv "$to.new" "$to"
}

fetch "$pleias/onnx/det.onnx" lines.onnx 99f7fac15b80f93a7baa1116d0f95dc4a11376747afd24459e7418e6850bfa63
fetch "$pleias/onnx/rec_base.onnx" letters.onnx 9497f6f647c9c6e4e16ab635427a2675e419dacdb9fca310cc9860aadfa72a9e
fetch "$openocr/ctc/int8/recognizer.onnx" again.onnx 8f03809b7a16e3294cb4dc04c04f95d6a5c42f9a66a10497370638d789d1639a
