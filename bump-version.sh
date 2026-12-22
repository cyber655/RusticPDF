#!/bin/bash
# Raises the version in Cargo.toml and Cargo.lock. Asks which part to raise, or
# takes it as an argument: ./bump-version.sh [patch|minor|major]
set -euo pipefail
cd "$(dirname "$0")"
old=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
if [[ ! $old =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]]; then
  echo "Cargo.toml has no version like 1.2.3" >&2
  exit 1
fi
major=${BASH_REMATCH[1]} minor=${BASH_REMATCH[2]} patch=${BASH_REMATCH[3]}
next_patch=$major.$minor.$((patch + 1))
next_minor=$major.$((minor + 1)).0
next_major=$((major + 1)).0.0

part=${1:-}
if [ -z "$part" ]; then
  echo "Current version: $old"
  echo "  1) patch  $next_patch  (default)"
  echo "  2) minor  $next_minor"
  echo "  3) major  $next_major"
  read -r -p "Which one? [1] " part
fi
case "$part" in
  "" | 1 | patch) new=$next_patch ;;
  2 | minor) new=$next_minor ;;
  3 | major) new=$next_major ;;
  *) echo "Unknown: $part. Use patch, minor or major." >&2; exit 1 ;;
esac

# Replaces only the version of the app, not those of its dependencies.
raise() {
  awk -v old="version = \"$old\"" -v new="version = \"$new\"" '
    /^\[/ { ours = 0 }
    $0 == "name = \"rusticpdf\"" { ours = 1 }
    ours && $0 == old { $0 = new; found++ }
    { print }
    END { exit found != 1 }
  ' "$1" || { echo "$1 does not have version $old, nothing was changed" >&2; return 1; }
}
toml=$(raise Cargo.toml)
lock=$(raise Cargo.lock)
printf '%s\n' "$toml" > Cargo.toml
printf '%s\n' "$lock" > Cargo.lock

echo "Raised $old to $new. To release it:"
echo "  git commit -m \"Version $new\" Cargo.toml Cargo.lock"
echo "  git tag v$new"
echo "  git push origin main v$new"
echo "Then start the deployment on GitHub: Actions > Deploy > Run workflow, with the tag v$new."
echo "Publish the draft of the release that it makes. Homebrew and WinGet then get it by themselves."
