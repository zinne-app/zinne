#!/usr/bin/env bash
# Build Zinne.app (Apple Silicon, ad-hoc signed) and an unsigned .dmg.
# The app carries the headless `zinne-cli` next to `zinne` in Contents/MacOS.
#   bundle-macos.sh [output dir]   (default: dist/ in the repo)
# Only the .dmg is written there; the .app is assembled in a temporary
# directory, so no second Zinne.app shows up in Spotlight or Open With.
# Touches nothing else outside the repo. The last stdout line is `dmg=<path>`.
# Needs Xcode Command Line Tools (codesign, vtool, plutil, hdiutil ship with macOS).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
target=aarch64-apple-darwin
out_dir="${1:-$root/dist}"

version=$(cargo metadata --no-deps --format-version 1 --manifest-path "$root/Cargo.toml" |
  /usr/bin/python3 -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "zinne-app"))')
mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"
dmg="$out_dir/Zinne-$version-arm64.dmg"

if ! rustup target list --installed | grep -qx "$target"; then
  rustup target add "$target"
fi
cargo build --release -p zinne-app -p zinne-cli --target "$target" --manifest-path "$root/Cargo.toml" >&2
bin="$root/target/$target/release/zinne"
cli="$root/target/$target/release/zinne-cli"

# Zinne.app, staged next to an Applications link: the .dmg's contents.
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/Zinne.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
ditto "$bin" "$app/Contents/MacOS/zinne"
ditto "$cli" "$app/Contents/MacOS/zinne-cli"
ditto "$root/assets/icon/zinne.icns" "$app/Contents/Resources/zinne.icns"

# The deployment target the binary was linked with.
minos=$(vtool -show-build "$app/Contents/MacOS/zinne" | awk '$1 == "minos" { print $2; exit }')
[ -n "$minos" ] || { echo "bundle-macos: no minos in the binary's build version" >&2; exit 1; }

cat >"$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>
	<string>dev.zinne.app</string>
	<key>CFBundleName</key>
	<string>Zinne</string>
	<key>CFBundleDisplayName</key>
	<string>Zinne</string>
	<key>CFBundleExecutable</key>
	<string>zinne</string>
	<key>CFBundleIconFile</key>
	<string>zinne</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$version</string>
	<key>CFBundleVersion</key>
	<string>$version</string>
	<key>LSMinimumSystemVersion</key>
	<string>$minos</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.developer-tools</string>
	<key>NSHighResolutionCapable</key>
	<true/>
</dict>
</plist>
EOF
plutil -lint -s "$app/Contents/Info.plist"

# The extra executable is signed first; signing the app seals it in.
codesign --force -s - "$app/Contents/MacOS/zinne-cli" >&2
codesign --force -s - "$app" >&2
codesign --verify --strict "$app"

# The .dmg.
ln -s /Applications "$stage/Applications"
rm -f "$dmg"
hdiutil create -quiet -format UDZO -volname Zinne -srcfolder "$stage" "$dmg"

echo "dmg=$dmg"
