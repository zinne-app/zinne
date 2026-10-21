#!/usr/bin/env bash
# Build Zinne.app and its .dmg, point the local Homebrew tap's cask at it, and
# refresh Homebrew's clone of the tap so `brew upgrade` sees it right away.
#   release-local.sh [--force]
# --force and ZINNE_TAP_DIR are passed to update-cask.sh.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
tap="${ZINNE_TAP_DIR:-$HOME/homebrew-zinne}"
tap_name=zinne-app/zinne

force=()
case "${1:-}" in
  --force) force=(--force) ;;
  "") ;;
  *)
    echo "usage: release-local.sh [--force]" >&2
    exit 2
    ;;
esac

version=$(cargo metadata --no-deps --format-version 1 --manifest-path "$root/Cargo.toml" |
  /usr/bin/python3 -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "zinne-app"))')

# Refuse before rebuilding: a rebuilt .dmg never matches the cask's sha256.
ZINNE_TAP_DIR="$tap" "$root/scripts/update-cask.sh" --check ${force[@]+"${force[@]}"} "$version"

out=$("$root/scripts/bundle-macos.sh")
dmg=$(printf '%s\n' "$out" | tail -n 1)
[[ "$dmg" == dmg=* ]] || { echo "release-local: bundle-macos.sh printed no dmg= line" >&2; exit 1; }
dmg=${dmg#dmg=}

ZINNE_TAP_DIR="$tap" "$root/scripts/update-cask.sh" ${force[@]+"${force[@]}"} "$version" "$dmg"

if brew tap | grep -qx "$tap_name"; then
  git -C "$(brew --repository "$tap_name")" pull -q --ff-only
  if brew list --cask zinne >/dev/null 2>&1; then
    echo "next: brew upgrade --cask zinne"
  else
    echo "next: brew install --cask zinne"
  fi
else
  echo "next: brew tap $tap_name \"$tap\" && brew install --cask zinne"
fi
