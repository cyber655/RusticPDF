#!/bin/sh
# Installs the newest version of the editor on a Mac, or replaces an older one:
#   curl -fsSL https://raw.githubusercontent.com/cyber655/rusticpdf/main/install-macos.sh | sh
# macOS only blocks apps without a signature by Apple when they are marked as
# downloaded. Browsers set that mark, curl does not.
#
# It goes to /Applications, or ~/Applications for users who may not write there.
# To choose another folder, end the command with: | sh -s -- <folder>
set -eu

repository=https://github.com/cyber655/rusticpdf

fail() {
  echo "$1" >&2
  exit 1
}

clean_up() {
  if [ -d "$temporary/dmg/RusticPDF.app" ]; then
    hdiutil detach -quiet -force "$temporary/dmg" || true
  fi
  rm -rf "$temporary" "$new"
}

# Called in the last line, so that nothing happens if the download of this
# script breaks off.
main() {
  [ "$(uname -s)" = Darwin ] || fail "This is only for macOS. Other systems: $repository#install"
  # Not `uname -m`, which says Intel in a terminal that runs with Rosetta.
  [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ] || fail "RusticPDF needs a Mac with Apple Silicon (M1 or newer)."
  [ "$(sw_vers -productVersion | cut -d. -f1)" -ge 13 ] || fail "RusticPDF needs macOS 13 or newer."

  folder=${1:-/Applications}
  if [ $# -eq 0 ] && [ ! -w "$folder" ]; then
    folder=$HOME/Applications
  fi
  mkdir -p "$folder"
  app=$folder/RusticPDF.app
  new=$folder/.RusticPDF-new-$$.app
  temporary=$(mktemp -d)
  trap clean_up EXIT
  trap 'exit 1' HUP INT TERM

  # GitHub forwards this address to the newest release, which is named after its version.
  page=$(curl -fsSL --proto '=https' --retry 3 -o /dev/null -w '%{url_effective}' "$repository/releases/latest") ||
    fail "GitHub cannot be reached."
  version=${page##*/v}
  case "$version" in
    "" | *[!0-9.]*) fail "No version found at $page" ;;
  esac

  echo "Downloading RusticPDF $version"
  curl -fL --progress-bar --proto '=https' --retry 3 -o "$temporary/RusticPDF.dmg" \
    "$repository/releases/download/v$version/RusticPDF-$version-macos-arm64.dmg" || fail "The download failed."
  mkdir "$temporary/dmg"
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$temporary/dmg" "$temporary/RusticPDF.dmg" < /dev/null ||
    fail "The download cannot be opened."

  # Copied next to the old one and swapped in, because overwriting an app that
  # is still open would crash it.
  ditto "$temporary/dmg/RusticPDF.app" "$new"
  codesign --verify --deep --strict "$new" || fail "The download is damaged."
  rm -rf "$app"
  mv "$new" "$app"
  echo "Installed $app"
  echo "If RusticPDF is open, quit it and start it again to use this version."
}

main "$@"
