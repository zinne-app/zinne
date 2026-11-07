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

# Windows: .ico holding the PNG exports as they are (Vista and later read them).
/usr/bin/env python3 - png zinne.ico <<'PY'
import struct, sys
src, out = sys.argv[1], sys.argv[2]
sizes = [16, 32, 48, 64, 128, 256]
images = [open(f"{src}/zinne-{px}.png", "rb").read() for px in sizes]
offset = 6 + 16 * len(images)
head = struct.pack("<HHH", 0, 1, len(images))
entries = b""
for px, data in zip(sizes, images):
    side = 0 if px == 256 else px  # 0 means 256 in an ICO entry
    entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
with open(out, "wb") as f:
    f.write(head + entries + b"".join(images))
PY
