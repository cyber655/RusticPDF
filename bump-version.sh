#!/bin/bash
# Raises the version in Cargo.toml and Cargo.lock, commits that and pushes it with
# its tag. Then it can release it. Asks which part to raise, or takes it
# as an argument: ./bump-version.sh [patch|minor|major]
#
# If something goes wrong, just run it again: a version that is not on GitHub yet
# is pushed instead of raised once more.
set -euo pipefail
cd "$(dirname "$0")"

# Windows opens this in a window of its own, which would close before anyone can
# read the last message.
if [[ $OSTYPE == @(msys|cygwin)* && -t 0 ]]; then
  trap 'read -r -p "Press Enter to close. " || true' EXIT
fi

fail() {
  echo "$1" >&2
  exit 1
}

# Everything that could stop it later is checked before anything changes.
[ "$(git branch --show-current)" = main ] || fail "Releases are made from main. Run this first: git switch main"
changes=$(git status --porcelain)
[ -z "$changes" ] || fail "Commit these changes first, or they would be missing in the new version:
$changes"
git fetch --quiet origin main || fail "GitHub cannot be reached, nothing was changed."
git merge-base --is-ancestor origin/main main || fail "GitHub has newer commits. Run this first: git pull"
command -v gh > /dev/null ||
  fail "The GitHub CLI is missing, nothing was changed. Install it from https://cli.github.com and run this again in a new window."
if ! gh api user --silent 2> /dev/null; then
  echo "You are not logged in to GitHub, so that comes first."
  gh auth login --hostname github.com --git-protocol https --web || fail "The login failed, nothing was changed."
fi

old=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
if [[ ! $old =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]]; then
  fail "Cargo.toml has no version like 1.2.3"
fi
major=${BASH_REMATCH[1]} minor=${BASH_REMATCH[2]} patch=${BASH_REMATCH[3]}
next_patch=$major.$minor.$((patch + 1))
next_minor=$major.$((minor + 1)).0
next_major=$((major + 1)).0.0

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

pushed=$(git ls-remote --tags origin "refs/tags/v$old")
if [ -z "$pushed" ]; then
  echo "Version $old is not on GitHub yet, so it is pushed now instead of raised again."
  new=$old
else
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
    *) fail "Unknown: $part. Use patch, minor or major." ;;
  esac
  [ -z "$(git ls-remote --tags origin "refs/tags/v$new")" ] || fail "GitHub already has v$new, nothing was changed."

  toml=$(raise Cargo.toml)
  lock=$(raise Cargo.lock)
  printf '%s\n' "$toml" > Cargo.toml
  printf '%s\n' "$lock" > Cargo.lock
  if ! git commit --quiet -m "Version $new" Cargo.toml Cargo.lock; then
    git restore --staged --worktree Cargo.toml Cargo.lock
    fail "The commit failed, the version is still $old."
  fi
  echo "Raised $old to $new"
fi

git rev-parse --quiet --verify "refs/tags/v$new" > /dev/null || git tag "v$new"
# Both or none of them.
git push --quiet --atomic origin main "v$new" ||
  fail "Version $new is only on this computer so far. Run ./bump-version.sh again to push it."
echo "Pushed main and v$new"

read -r -p "Release version $new now? [Y/n] " answer || answer=n
if [[ $answer == [nN]* ]] || ! gh workflow run deploy.yml --ref "v$new"; then
  echo "Version $new is not released yet. To do that on GitHub: Actions > Deploy > Run workflow, with the tag v$new."
  exit
fi
echo "GitHub now tests and builds version $new. If all of that works, it publishes the release and brings it to Homebrew and WinGet."
