#!/bin/zsh
# Build zinne and the input helper, then launch zinne on a collection.
#   launch.sh [COLLECTION_DIR]
# Without a directory, a fresh copy of the sample-api test fixture is used,
# so the app never edits files in the repo. Prints the window's bounds.
set -e
repo=$(git -C "${0:A:h}" rev-parse --show-toplevel)
out=$repo/target/zinne-drive
mkdir -p $out

if pgrep -x zinne >/dev/null; then
  echo "zinne is already running (pid $(pgrep -x zinne)); quit it first: drive.sh quit" >&2
  exit 1
fi

cargo build -q -p zinne-app --manifest-path $repo/Cargo.toml
src=${0:A:h}/input.swift
if [[ ! -x $out/input || $src -nt $out/input ]]; then
  swiftc -O $src -o $out/input
fi

dir=${1:-}
if [[ -z $dir ]]; then
  dir=$(mktemp -d)/sample-api
  cp -R $repo/crates/zinne-core/tests/fixtures/sample-api $dir
fi

ZINNE_OPEN=$dir $repo/target/debug/zinne > $out/app.log 2>&1 &
echo $! > $out/app.pid

for _ in {1..40}; do
  b=$(osascript -e 'tell application "System Events" to tell process "zinne" to get {position, size} of window 1' 2>/dev/null) && break
  sleep 0.25
done
[[ -n $b ]] || { echo "no zinne window after 10s; see $out/app.log" >&2; exit 1; }
echo "collection: $dir"
echo "window: $b   (x, y, width, height in screen points)"
