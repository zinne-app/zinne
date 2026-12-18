#!/usr/bin/env bash
# Point the tap's zinne cask at a published GitHub release's .dmg and commit it
# there (never pushes).
#   update-cask.sh [--force] [<version>]   (default: the version in Cargo.toml)
# The .dmg is downloaded from the v<version> release to take its sha256, so run
# this after the Release workflow has published that release.
# Tap: $ZINNE_TAP_DIR, default ~/homebrew-zinne; created with `git init` if
# missing. Releases: $ZINNE_RELEASES_URL, default the zinne-app/zinne GitHub
# releases (the tests point it at local files). Only the cask's version, sha256
# and url lines are rewritten, and a missing zinne-cli `binary` line is added
# after the zinne one; every other line is kept.
# Exit: 0 updated or already current, 1 refused, 2 usage error.
set -euo pipefail

usage() {
  echo "usage: update-cask.sh [--force] [<version>]" >&2
  exit 2
}
refuse() {
  echo "update-cask: $1" >&2
  exit 1
}

root="$(cd "$(dirname "$0")/.." && pwd)"
tap="${ZINNE_TAP_DIR:-$HOME/homebrew-zinne}"
releases="${ZINNE_RELEASES_URL:-https://github.com/zinne-app/zinne/releases/download}"
cask="$tap/Casks/zinne.rb"

force=0
if [ "${1:-}" = --force ]; then
  force=1
  shift
fi
[ $# -le 1 ] || usage
case "${1:-}" in -*) usage ;; esac
if [ $# -eq 1 ]; then
  version=$1
else
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)
  [ -n "$version" ] || refuse "no version in $root/Cargo.toml; pass one"
fi

if [ -e "$tap" ]; then
  [ -d "$tap/.git" ] || refuse "$tap exists but is not a git repository"
  [ -z "$(git -C "$tap" status --porcelain)" ] || refuse "$tap has uncommitted changes; commit or discard them first"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

dmg_url="$releases/v$version/Zinne-$version-arm64.dmg"
curl -fsSL -o "$tmp/zinne.dmg" "$dmg_url" ||
  refuse "can't download $dmg_url; push the v$version tag and wait for the Release workflow to publish it"
sha=$(shasum -a 256 "$tmp/zinne.dmg" | awk '{ print $1 }')

if [ ! -e "$tap" ]; then
  mkdir -p "$tap"
  git -C "$tap" init -q
fi
mkdir -p "$tap/Casks"

version_line="  version \"$version\""
sha_line="  sha256 \"$sha\""
url_line="  url \"$releases/v#{version}/Zinne-#{version}-arm64.dmg\""
app_bin_line='  binary "#{Dir.home}/Applications/Zinne.app/Contents/MacOS/zinne"'
cli_bin_line='  binary "#{Dir.home}/Applications/Zinne.app/Contents/MacOS/zinne-cli"'

if [ -f "$cask" ]; then
  for prefix in '  version "' '  sha256 "' '  url "'; do
    grep -q "^$prefix" "$cask" || refuse "$cask has no line starting with '$prefix'; fix it by hand"
  done
  current_version=$(sed -n 's/^  version "\(.*\)"$/\1/p' "$cask" | head -n 1)
  current_sha=$(sed -n 's/^  sha256 "\(.*\)"$/\1/p' "$cask" | head -n 1)
  current_url=$(grep -m 1 '^  url "' "$cask")
  add_cli=0
  if ! grep -qxF "$cli_bin_line" "$cask"; then
    grep -qxF "$app_bin_line" "$cask" || refuse "$cask has no zinne binary line to add the zinne-cli one after; fix it by hand"
    add_cli=1
  fi
  if [ "$current_version" = "$version" ] && [ "$current_sha" = "$sha" ] && [ "$current_url" = "$url_line" ] && [ "$add_cli" -eq 0 ]; then
    echo "cask: zinne $version already current"
    exit 0
  fi
  if [ "$current_version" = "$version" ] && [ "$current_sha" != "$sha" ] && [ "$force" -eq 0 ]; then
    refuse "the cask already has zinne $version with another .dmg; Homebrew won't upgrade to the same version, so release a new one, or pass --force"
  fi
  awk -v v="$version_line" -v s="$sha_line" -v u="$url_line" \
    -v app_bin="$app_bin_line" -v cli_bin="$cli_bin_line" -v add_cli="$add_cli" '
    /^  version "/ { print v; next }
    /^  sha256 "/ { print s; next }
    /^  url "/ { print u; next }
    $0 == app_bin && add_cli == 1 { print; print cli_bin; next }
    { print }
  ' "$cask" >"$tmp/zinne.rb"
else
  cat >"$tmp/zinne.rb" <<EOF
cask "zinne" do
$version_line
$sha_line

$url_line
  name "Zinne"
  desc "Fast, native desktop REST client"
  homepage "https://github.com/zinne-app/zinne"

  depends_on arch: :arm64
  depends_on :macos

  # ~/Applications: copying into /Applications needs sudo.
  app "Zinne.app", target: "~/Applications/Zinne.app"
  binary "#{Dir.home}/Applications/Zinne.app/Contents/MacOS/zinne"
  binary "#{Dir.home}/Applications/Zinne.app/Contents/MacOS/zinne-cli"

  # Homebrew quarantines the download; an ad-hoc signed app is then blocked.
  postflight_steps do
    run "/usr/bin/xattr",
        args:           ["-dr", "com.apple.quarantine", "#{Dir.home}/Applications/Zinne.app"],
        writable_paths: ["#{Dir.home}/Applications/Zinne.app"]
  end

  zap trash: [
    "~/.config/zinne",
    "~/.local/share/zinne",
  ]
end
EOF
fi

mv "$tmp/zinne.rb" "$cask"
git -C "$tap" add Casks/zinne.rb
git -C "$tap" commit -q -m "zinne $version"
echo "cask: zinne $version committed in $tap"
echo "next: git -C \"$tap\" push, then brew update && brew upgrade --cask zinne"
