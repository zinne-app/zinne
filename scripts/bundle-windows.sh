#!/usr/bin/env bash
# Cross-compile Zinne for Windows (x64) on macOS and zip it:
# zinne.exe (the app, icon embedded) and zinne-cli.exe in a Zinne-<version>
# folder. Unsigned, so SmartScreen warns on first launch.
#   bundle-windows.sh [output dir]   (default: dist/ in the repo)
# The last stdout line is `zip=<path>`.
# Needs `brew install llvm` and `cargo install --locked cargo-xwin`. The first
# run downloads the Microsoft CRT and Windows SDK into cargo-xwin's cache, which
# means accepting Microsoft's license (XWIN_ACCEPT_LICENSE=1 below).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
target=x86_64-pc-windows-msvc
out_dir="${1:-$root/dist}"

llvm="$(brew --prefix llvm 2>/dev/null)/bin"
[ -x "$llvm/clang-cl" ] || { echo "bundle-windows: needs LLVM (brew install llvm)" >&2; exit 1; }
command -v cargo-xwin >/dev/null ||
  { echo "bundle-windows: needs cargo-xwin (cargo install --locked cargo-xwin)" >&2; exit 1; }
export PATH="$llvm:$PATH"

version=$(cargo metadata --no-deps --format-version 1 --manifest-path "$root/Cargo.toml" |
  /usr/bin/python3 -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "zinne-app"))')
mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"
zip="$out_dir/Zinne-$version-x64-windows.zip"

if ! rustup target list --installed | grep -qx "$target"; then
  rustup target add "$target"
fi

# crt-static: no VCRUNTIME140.dll needed on the user's machine.
# gpui-pre-windows with debug assertions: its release build wants HLSL shaders
# precompiled by fxc.exe, which only runs on Windows; this way they are
# compiled at startup by d3dcompiler_47.dll (part of Windows 10 and 11).
XWIN_ACCEPT_LICENSE=1 cargo xwin build --release -p zinne-app -p zinne-cli \
  --target "$target" --manifest-path "$root/Cargo.toml" \
  --config "target.$target.rustflags=['-C', 'target-feature=+crt-static']" \
  --config 'profile.release.package.gpui-pre-windows.debug-assertions=true' >&2

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/Zinne-$version"
cp "$root/target/$target/release/zinne.exe" "$root/target/$target/release/zinne-cli.exe" \
  "$stage/Zinne-$version/"

# No C runtime DLL may be left over; the system ones every Windows has are fine.
if llvm-readobj --coff-imports "$stage/Zinne-$version/zinne.exe" | grep -qi 'Name: vcruntime'; then
  echo "bundle-windows: zinne.exe still imports the VC runtime" >&2
  exit 1
fi

rm -f "$zip"
(cd "$stage" && zip -qr -X "$zip" "Zinne-$version")

echo "zip=$zip"
