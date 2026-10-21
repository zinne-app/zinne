#!/usr/bin/env bash
# Build Zinne.app and its .dmg with bundle-macos.sh, then check them.
# Needs an unlocked screen: the last checks start the bundled binary.
# Prints `ok: <name>` per check and stops at the first `FAIL: <name>: <detail>`.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
app="$root/dist/Zinne.app"
startup_timeout=30

fail() { # <name> <detail>
  echo "FAIL: $1: $2" >&2
  exit 1
}
ok() { echo "ok: $1"; }

version=$(cargo metadata --no-deps --format-version 1 --manifest-path "$root/Cargo.toml" |
  /usr/bin/python3 -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "zinne-app"))')

out=$("$root/scripts/bundle-macos.sh") || fail bundle "bundle-macos.sh exited $?"
dmg=$(printf '%s\n' "$out" | tail -n 1)
[[ "$dmg" == dmg=* ]] || fail bundle "last line is not dmg=<path>: $dmg"
dmg=${dmg#dmg=}

# layout
[ -f "$app/Contents/Info.plist" ] || fail layout "no Contents/Info.plist"
[ -x "$app/Contents/MacOS/zinne" ] || fail layout "no executable Contents/MacOS/zinne"
[ -f "$app/Contents/Resources/zinne.icns" ] || fail layout "no Contents/Resources/zinne.icns"
ok layout

# plist
plist="$app/Contents/Info.plist"
expect_key() { # <key> <value>
  local got
  got=$(plutil -extract "$1" raw "$plist" 2>/dev/null) || fail plist "$1 missing"
  [ "$got" = "$2" ] || fail plist "$1 is '$got', want '$2'"
}
expect_key CFBundleIdentifier dev.zinne.app
expect_key CFBundleName Zinne
expect_key CFBundleDisplayName Zinne
expect_key CFBundleExecutable zinne
expect_key CFBundleIconFile zinne
expect_key CFBundleShortVersionString "$version"
expect_key CFBundleVersion "$version"
expect_key CFBundlePackageType APPL
expect_key NSHighResolutionCapable true
expect_key LSApplicationCategoryType public.app-category.developer-tools
minos=$(plutil -extract LSMinimumSystemVersion raw "$plist" 2>/dev/null) || fail plist "LSMinimumSystemVersion missing"
[ -n "$minos" ] || fail plist "LSMinimumSystemVersion is empty"
ok plist

# arch
archs=$(lipo -archs "$app/Contents/MacOS/zinne")
[ "$archs" = arm64 ] || fail arch "lipo -archs printed '$archs', want 'arm64'"
ok arch

# signature
codesign --verify --strict "$app" 2>/dev/null || fail signature "codesign --verify --strict failed"
ok signature

# dmg_name
[[ "$dmg" == */dist/Zinne-"$version"-arm64.dmg ]] || fail dmg_name "$dmg"
[ -f "$dmg" ] || fail dmg_name "$dmg does not exist"
ok dmg_name

# dmg_contents
tmp=$(mktemp -d)
mnt="$tmp/mnt"
mkdir "$mnt"
cleanup() {
  hdiutil detach -quiet "$mnt" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mnt" "$dmg" || fail dmg_contents "hdiutil attach failed"
[ -x "$mnt/Zinne.app/Contents/MacOS/zinne" ] || fail dmg_contents "no Zinne.app inside"
[ -L "$mnt/Applications" ] || fail dmg_contents "Applications is not a symlink"
[ "$(readlink "$mnt/Applications")" = /Applications ] || fail dmg_contents "Applications points elsewhere"
hdiutil detach -quiet "$mnt" || fail dmg_contents "hdiutil detach failed"
ok dmg_contents

# startup
home="$tmp/home"
mkdir "$home"
real_settings="$HOME/.config/zinne/settings.toml"
mtime_before=$(stat -f %m "$real_settings" 2>/dev/null || echo none)
log="$tmp/startup.log"
env -u ZINNE_OPEN HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" \
  ZINNE_MEASURE_STARTUP=1 "$app/Contents/MacOS/zinne" >"$log" 2>&1 &
pid=$!
waited=0
while kill -0 "$pid" 2>/dev/null; do
  if [ "$waited" -ge "$startup_timeout" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    fail startup "no frame within $startup_timeout s (screen locked or no display?)"
  fi
  sleep 1
  waited=$((waited + 1))
done
status=0
wait "$pid" || status=$?
[ "$status" -eq 0 ] || fail startup "exited $status: $(tail -n 5 "$log")"
grep -Eq '^startup_ms=[0-9]+$' "$log" || fail startup "no startup_ms line: $(tail -n 5 "$log")"
ok startup

# no_user_data
[ -z "$(find "$home" -name 'history.sqlite*' -print -quit)" ] || fail no_user_data "history file created"
mtime_after=$(stat -f %m "$real_settings" 2>/dev/null || echo none)
[ "$mtime_before" = "$mtime_after" ] || fail no_user_data "the real settings.toml changed"
ok no_user_data

echo "check-bundle: all ok"
