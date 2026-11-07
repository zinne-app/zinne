#!/usr/bin/env bash
# Point the local tap's zinne cask at a .dmg and commit it there (never pushes).
#   update-cask.sh [--force] <version> <dmg path>
#   update-cask.sh --check [--force] <version>
# --check runs every refusal check that doesn't need the .dmg (a non-git or
# dirty tap, and without --force the version already in the cask) and writes nothing, so a release
# can stop before rebuilding the .dmg the cask points to: builds aren't
# byte-reproducible, so a rebuild would break the cask's sha256.
# Tap: $ZINNE_TAP_DIR, default ~/homebrew-zinne; created with
# `git init` if missing. Only the cask's version, sha256 and url lines are
# rewritten, and a missing zinne-cli `binary` line is added after the zinne
# one; every other line is kept.
# Exit: 0 updated or already current, 1 refused, 2 usage error.
set -euo pipefail

usage() {
  echo "usage: update-cask.sh [--force] <version> <dmg path> | --check [--force] <version>" >&2
  exit 2
}
refuse() {
  echo "update-cask: $1" >&2
  exit 1
}

bump_message() { # <version>
  echo "the cask already has zinne $1; bump version in Cargo.toml (Homebrew won't upgrade to the same version), or pass --force"
}

tap="${ZINNE_TAP_DIR:-$HOME/homebrew-zinne}"
cask="$tap/Casks/zinne.rb"

check_tap() {
  if [ -e "$tap" ]; then
    [ -d "$tap/.git" ] || refuse "$tap exists but is not a git repository"
    [ -z "$(git -C "$tap" status --porcelain)" ] || refuse "$tap has uncommitted changes; commit or discard them first"
  fi
}

if [ "${1:-}" = --check ]; then
  shift
  check_force=0
  if [ "${1:-}" = --force ]; then
    check_force=1
    shift
  fi
  [ $# -eq 1 ] || usage
  check_tap
  if [ "$check_force" -eq 0 ] && [ -f "$cask" ] && grep -qx "  version \"$1\"" "$cask"; then
    refuse "$(bump_message "$1")"
  fi
  exit 0
fi

force=0
if [ "${1:-}" = --force ]; then
  force=1
  shift
fi
[ $# -eq 2 ] || usage
version=$1
[ -f "$2" ] || { echo "update-cask: no such .dmg: $2" >&2; usage; }
dmg_dir="$(cd "$(dirname "$2")" && pwd)"
sha=$(shasum -a 256 "$2" | awk '{ print $1 }')

check_tap
if [ ! -e "$tap" ]; then
  mkdir -p "$tap"
  git -C "$tap" init -q
fi
mkdir -p "$tap/Casks"

version_line="  version \"$version\""
sha_line="  sha256 \"$sha\""
url_line="  url \"file://$dmg_dir/Zinne-#{version}-arm64.dmg\""
app_bin_line='  binary "#{Dir.home}/Applications/Zinne.app/Contents/MacOS/zinne"'
cli_bin_line='  binary "#{Dir.home}/Applications/Zinne.app/Contents/MacOS/zinne-cli"'

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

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
    refuse "$(bump_message "$version")"
  fi
  awk -v v="$version_line" -v s="$sha_line" -v u="$url_line" \
    -v app_bin="$app_bin_line" -v cli_bin="$cli_bin_line" -v add_cli="$add_cli" '
    /^  version "/ { print v; next }
    /^  sha256 "/ { print s; next }
    /^  url "/ { print u; next }
    $0 == app_bin && add_cli == 1 { print; print cli_bin; next }
    { print }
  ' "$cask" >"$tmp"
else
  cat >"$tmp" <<EOF
cask "zinne" do
$version_line
$sha_line

$url_line
  name "Zinne"
  desc "Fast, native desktop REST client"
  homepage "https://github.com/zinne-app/zinne"

  depends_on arch: :arm64

  # ~/Applications: copying into /Applications needs sudo on the owner's Mac.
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

mv "$tmp" "$cask"
git -C "$tap" add Casks/zinne.rb
git -C "$tap" commit -q -m "zinne $version"
echo "cask: zinne $version committed"
