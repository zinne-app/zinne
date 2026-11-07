#!/usr/bin/env bash
# Build Zinne.app and its .dmg with bundle-macos.sh into a temporary directory,
# then check the app inside the mounted .dmg (what ships). dist/ is never
# touched, so the .dmg a released cask points to keeps its sha256.
# Needs an unlocked screen: the last checks start the bundled binary.
# Prints `ok: <name>` per check and stops at the first `FAIL: <name>: <detail>`.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
startup_timeout=30

fail() { # <name> <detail>
  echo "FAIL: $1: $2" >&2
  exit 1
}
ok() { echo "ok: $1"; }
digest() { # <file> -> sha256, or "none"
  if [ -e "$1" ]; then shasum -a 256 "$1" | awk '{ print $1 }'; else echo none; fi
}

version=$(cargo metadata --no-deps --format-version 1 --manifest-path "$root/Cargo.toml" |
  /usr/bin/python3 -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "zinne-app"))')

tmp=$(mktemp -d)
mnt="$tmp/mnt"
out_dir="$tmp/out"
mkdir "$mnt"
pid=
# The .dmg is attached at $mnt: its device differs from its parent's.
mounted() { [ -d "$mnt" ] && [ "$(stat -f %d "$mnt")" != "$(stat -f %d "$tmp")" ]; }
cleanup() {
  [ -n "$pid" ] && kill -9 "$pid" 2>/dev/null
  # Just after the app exits the volume can still be busy for a moment.
  if mounted; then
    for _ in 1 2 3 4 5; do
      hdiutil detach -quiet "$mnt" 2>/dev/null && break
      sleep 1
    done
    mounted && hdiutil detach -quiet -force "$mnt" 2>/dev/null
  fi
  # Never recurse into a volume that is still attached.
  mounted || rm -rf "$tmp"
}
trap cleanup EXIT

dist_dmg="$root/dist/Zinne-$version-arm64.dmg"
dist_before=$(digest "$dist_dmg")

out=$("$root/scripts/bundle-macos.sh" "$out_dir") || fail bundle "bundle-macos.sh exited $?"
dmg=$(printf '%s\n' "$out" | tail -n 1)
[[ "$dmg" == dmg=* ]] || fail bundle "last line is not dmg=<path>: $dmg"
dmg=${dmg#dmg=}

# dmg_name
[ "$dmg" = "$out_dir/Zinne-$version-arm64.dmg" ] || fail dmg_name "$dmg"
[ -f "$dmg" ] || fail dmg_name "$dmg does not exist"
ok dmg_name

# no_app_left: a Zinne.app outside the .dmg would show up in Spotlight next to the installed one.
[ ! -e "$out_dir/Zinne.app" ] || fail no_app_left "Zinne.app left in the output directory"
ok no_app_left

# dist_untouched
[ "$(digest "$dist_dmg")" = "$dist_before" ] || fail dist_untouched "$dist_dmg changed"
[ ! -e "$root/dist/Zinne.app" ] || fail dist_untouched "dist/Zinne.app exists"
ok dist_untouched

# dmg_contents
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mnt" "$dmg" || fail dmg_contents "hdiutil attach failed"
app="$mnt/Zinne.app"
[ -d "$app" ] || fail dmg_contents "no Zinne.app inside"
[ -L "$mnt/Applications" ] || fail dmg_contents "Applications is not a symlink"
[ "$(readlink "$mnt/Applications")" = /Applications ] || fail dmg_contents "Applications points elsewhere"
ok dmg_contents

# layout
[ -f "$app/Contents/Info.plist" ] || fail layout "no Contents/Info.plist"
[ -x "$app/Contents/MacOS/zinne" ] || fail layout "no executable Contents/MacOS/zinne"
[ -x "$app/Contents/MacOS/zinne-cli" ] || fail layout "no executable Contents/MacOS/zinne-cli"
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
for exe in zinne zinne-cli; do
  archs=$(lipo -archs "$app/Contents/MacOS/$exe")
  [ "$archs" = arm64 ] || fail arch "$exe: lipo -archs printed '$archs', want 'arm64'"
done
ok arch

# signature
codesign --verify --strict "$app" 2>/dev/null || fail signature "codesign --verify --strict failed"
codesign --verify --strict "$app/Contents/MacOS/zinne-cli" 2>/dev/null || fail signature "zinne-cli: codesign --verify --strict failed"
ok signature

# cli: runs without a display and reports the release version.
cli_version=$("$app/Contents/MacOS/zinne-cli" --version 2>&1) || fail cli "zinne-cli --version exited $?: $cli_version"
[ "$cli_version" = "zinne-cli $version" ] || fail cli "zinne-cli --version printed '$cli_version', want 'zinne-cli $version'"
ok cli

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
    kill -9 "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    pid=
    fail startup "no frame within $startup_timeout s (screen locked or no display?)"
  fi
  sleep 1
  waited=$((waited + 1))
done
status=0
wait "$pid" || status=$?
pid=
[ "$status" -eq 0 ] || fail startup "exited $status: $(tail -n 5 "$log")"
grep -Eq '^startup_ms=[0-9]+$' "$log" || fail startup "no startup_ms line: $(tail -n 5 "$log")"
ok startup

# no_user_data
[ -z "$(find "$home" -name 'history.sqlite*' -print -quit)" ] || fail no_user_data "history file created"
mtime_after=$(stat -f %m "$real_settings" 2>/dev/null || echo none)
[ "$mtime_before" = "$mtime_after" ] || fail no_user_data "the real settings.toml changed"
ok no_user_data

echo "check-bundle: all ok"
