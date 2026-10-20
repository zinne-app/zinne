#!/usr/bin/env bash
# Regenerate the app icon exports from the two SVG sources.
#   zinne.svg        64 px and up
#   zinne-small.svg  32 px and below
# Needs `resvg` (cargo install resvg) and, for the .icns, macOS `iconutil`.
set -euo pipefail

cd "$(dirname "$0")"

render() { # <px> <out>
  local src=zinne.svg
  if [ "$1" -le 32 ]; then src=zinne-small.svg; fi
  resvg -w "$1" -h "$1" "$src" "$2"
}

# Linux: hicolor-style PNGs.
mkdir -p png
for px in 16 32 48 64 128 256 512 1024; do
  render "$px" "png/zinne-$px.png"
done

# macOS: .icns via an .iconset.
if command -v iconutil >/dev/null; then
  set_dir=$(mktemp -d)/zinne.iconset
  mkdir -p "$set_dir"
  for px in 16 32 128 256 512; do
    render "$px" "$set_dir/icon_${px}x${px}.png"
    render $((px * 2)) "$set_dir/icon_${px}x${px}@2x.png"
  done
  iconutil -c icns "$set_dir" -o zinne.icns
else
  echo "iconutil not found; skipped zinne.icns" >&2
fi
