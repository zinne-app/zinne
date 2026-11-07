#!/usr/bin/env bash
# Tests for update-cask.sh, each in a throwaway tap with a fake .dmg.
# Prints `ok: <case>` or `FAIL: <case>: <detail>`; exits non-zero on any failure.
set -uo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
update="$root/scripts/update-cask.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failures=0

# git in a tap without depending on the global identity.
tgit() { git -c user.name=test -c user.email=test@example.invalid -C "$tap" "$@"; }

# A fresh tap path (not created) and a fake .dmg dir for one case.
setup() {
  local case_dir="$work/$1"
  mkdir -p "$case_dir/dist"
  tap="$case_dir/tap"
  dist="$case_dir/dist"
}
fake_dmg() { # <version> <content> -> path
  local path="$dist/Zinne-$1-arm64.dmg"
  printf '%s' "$2" >"$path"
  echo "$path"
}
sha() { shasum -a 256 "$1" | awk '{ print $1 }'; }
run() { # update-cask.sh args...; sets $status, $stdout, $stderr
  stdout=$(ZINNE_TAP_DIR="$tap" GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid \
    GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid \
    "$update" "$@" 2>"$work/stderr")
  status=$?
  stderr=$(cat "$work/stderr")
}
commits() { tgit rev-list --count HEAD; }
cask() { cat "$tap/Casks/zinne.rb"; }

check() { # <case> <condition-description> <command...>
  local name=$1 what=$2
  shift 2
  if ! "$@"; then
    echo "FAIL: $name: $what (status=$status stdout=$stdout stderr=$stderr)"
    failures=$((failures + 1))
    return 1
  fi
}
pass() { echo "ok: $1"; }

expected_cask() { # <version> <sha> <dist>
  cat <<EOF
cask "zinne" do
  version "$1"
  sha256 "$2"

  url "file://$3/Zinne-#{version}-arm64.dmg"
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
}

t_missing_tap_is_created() {
  local c=missing_tap_is_created
  setup $c
  local dmg
  dmg=$(fake_dmg 0.9.0 one)
  run 0.9.0 "$dmg"
  check $c "exit 0" test "$status" -eq 0 || return
  check $c "cask matches the template" test "$(cask)" = "$(expected_cask 0.9.0 "$(sha "$dmg")" "$dist")" || return
  check $c "one commit" test "$(commits)" -eq 1 || return
  check $c "subject" test "$(tgit log -1 --format=%s)" = "zinne 0.9.0" || return
  check $c "prints committed" grep -q "cask: zinne 0.9.0 committed" <<<"$stdout" || return
  pass $c
}

t_update_bumps_three_lines() {
  local c=update_bumps_three_lines
  setup $c
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  local dmg
  dmg=$(fake_dmg 0.9.1 two)
  run 0.9.1 "$dmg"
  check $c "exit 0" test "$status" -eq 0 || return
  # The url line spells the version as #{version}, so with the same dist dir
  # only version and sha256 change; any changed line must be an owned one.
  local changed
  changed=$(tgit diff HEAD~1 -U0 -- Casks/zinne.rb | grep -E '^[-+] ' | grep -cvE '^[-+]  (version|sha256|url) "')
  check $c "only owned lines changed ($changed others)" test "$changed" -eq 0 || return
  check $c "version and sha256 changed" test "$(tgit diff HEAD~1 --numstat -- Casks/zinne.rb | awk '{ print $1 "/" $2 }')" = "2/2" || return
  check $c "new sha" grep -q "sha256 \"$(sha "$dmg")\"" "$tap/Casks/zinne.rb" || return
  check $c "subject" test "$(tgit log -1 --format=%s)" = "zinne 0.9.1" || return
  pass $c
}

t_same_version_same_sha_is_noop() {
  local c=same_version_same_sha_is_noop
  setup $c
  local dmg
  dmg=$(fake_dmg 0.9.0 one)
  run 0.9.0 "$dmg"
  run 0.9.0 "$dmg"
  check $c "exit 0" test "$status" -eq 0 || return
  check $c "already current" grep -q "already current" <<<"$stdout" || return
  check $c "no new commit" test "$(commits)" -eq 1 || return
  pass $c
}

t_same_version_new_sha_refuses() {
  local c=same_version_new_sha_refuses
  setup $c
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  local before
  before=$(cask)
  run 0.9.0 "$(fake_dmg 0.9.0 changed)"
  check $c "exit 1" test "$status" -eq 1 || return
  check $c "mentions bump and Cargo.toml" grep -q "bump.*Cargo.toml" <<<"$stderr" || return
  check $c "cask unchanged" test "$(cask)" = "$before" || return
  check $c "no new commit" test "$(commits)" -eq 1 || return
  pass $c
}

t_force_overwrites() {
  local c=force_overwrites
  setup $c
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  local dmg
  dmg=$(fake_dmg 0.9.0 changed)
  run --force 0.9.0 "$dmg"
  check $c "exit 0" test "$status" -eq 0 || return
  check $c "new sha" grep -q "sha256 \"$(sha "$dmg")\"" "$tap/Casks/zinne.rb" || return
  check $c "one more commit" test "$(commits)" -eq 2 || return
  pass $c
}

t_dirty_tap_refuses() {
  local c=dirty_tap_refuses
  setup $c
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  local before
  before=$(cask)
  touch "$tap/stray"
  run 0.9.1 "$(fake_dmg 0.9.1 two)"
  check $c "exit 1" test "$status" -eq 1 || return
  check $c "cask unchanged" test "$(cask)" = "$before" || return
  pass $c
}

t_non_git_dir_refuses() {
  local c=non_git_dir_refuses
  setup $c
  mkdir -p "$tap"
  touch "$tap/something"
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  check $c "exit 1" test "$status" -eq 1 || return
  check $c "no .git" test ! -e "$tap/.git" || return
  pass $c
}

t_hand_edits_survive() {
  local c=hand_edits_survive
  setup $c
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  local edited="$work/$c.rb"
  awk '/^end$/ { print "  caveats \"hand note\"" } { print }' \
    <(sed 's/^  desc ".*"$/  desc "My own words"/' "$tap/Casks/zinne.rb") >"$edited"
  mv "$edited" "$tap/Casks/zinne.rb"
  tgit commit -qam "hand edits"
  run 0.9.1 "$(fake_dmg 0.9.1 two)"
  check $c "exit 0" test "$status" -eq 0 || return
  check $c "desc kept" grep -qx '  desc "My own words"' "$tap/Casks/zinne.rb" || return
  check $c "caveats kept" grep -qx '  caveats "hand note"' "$tap/Casks/zinne.rb" || return
  check $c "version bumped" grep -qx '  version "0.9.1"' "$tap/Casks/zinne.rb" || return
  pass $c
}

t_missing_owned_line_refuses() {
  local c=missing_owned_line_refuses
  setup $c
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  grep -v '^  sha256 ' "$tap/Casks/zinne.rb" >"$work/$c.rb"
  mv "$work/$c.rb" "$tap/Casks/zinne.rb"
  tgit commit -qam "drop sha256"
  local before
  before=$(cask)
  run 0.9.1 "$(fake_dmg 0.9.1 two)"
  check $c "exit 1" test "$status" -eq 1 || return
  check $c "cask unchanged" test "$(cask)" = "$before" || return
  pass $c
}

t_usage_errors() {
  local c=usage_errors
  setup $c
  run
  check $c "no arguments exit 2" test "$status" -eq 2 || return
  run 0.9.0 "$dist/missing.dmg"
  check $c "missing dmg exit 2" test "$status" -eq 2 || return
  pass $c
}

t_check_refuses_before_a_build() {
  local c=check_refuses_before_a_build
  setup $c
  run --check 0.9.0
  check $c "no tap yet: exit 0" test "$status" -eq 0 || return
  check $c "no tap yet: nothing created" test ! -e "$tap" || return
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  local before
  before=$(cask)
  run --check 0.9.0
  check $c "released version: exit 1" test "$status" -eq 1 || return
  check $c "mentions bump and Cargo.toml" grep -q "bump.*Cargo.toml" <<<"$stderr" || return
  run --check 0.9.1
  check $c "new version: exit 0" test "$status" -eq 0 || return
  run --check --force 0.9.0
  check $c "released version with --force: exit 0" test "$status" -eq 0 || return
  touch "$tap/stray"
  run --check 0.9.1
  check $c "dirty tap: exit 1" test "$status" -eq 1 || return
  run --check --force 0.9.1
  check $c "dirty tap with --force: exit 1" test "$status" -eq 1 || return
  check $c "cask unchanged" test "$(cask)" = "$before" || return
  check $c "no new commit" test "$(commits)" -eq 1 || return
  pass $c
}

t_template_clears_quarantine() {
  local c=template_clears_quarantine
  setup $c
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  check $c "exit 0" test "$status" -eq 0 || return
  check $c "postflight clears quarantine" grep -q '"-dr", "com.apple.quarantine", "#{Dir.home}/Applications/Zinne.app"' "$tap/Casks/zinne.rb" || return
  pass $c
}

t_old_cask_gets_cli_binary() {
  local c=old_cask_gets_cli_binary
  setup $c
  local dmg
  dmg=$(fake_dmg 0.9.0 one)
  run 0.9.0 "$dmg"
  local cli_line='  binary "#{Dir.home}/Applications/Zinne.app/Contents/MacOS/zinne-cli"'
  # A cask written before zinne-cli shipped.
  grep -vxF "$cli_line" "$tap/Casks/zinne.rb" >"$work/$c.rb"
  mv "$work/$c.rb" "$tap/Casks/zinne.rb"
  tgit commit -qam "cask without zinne-cli"
  # Same version and .dmg: the only change is the added line.
  run 0.9.0 "$dmg"
  check $c "exit 0" test "$status" -eq 0 || return
  check $c "cask matches the template" test "$(cask)" = "$(expected_cask 0.9.0 "$(sha "$dmg")" "$dist")" || return
  check $c "one more commit" test "$(commits)" -eq 3 || return
  run 0.9.0 "$dmg"
  check $c "then already current" grep -q "already current" <<<"$stdout" || return
  check $c "line added once" test "$(grep -cxF "$cli_line" "$tap/Casks/zinne.rb")" -eq 1 || return
  pass $c
}

t_old_cask_without_app_binary_refuses() {
  local c=old_cask_without_app_binary_refuses
  setup $c
  run 0.9.0 "$(fake_dmg 0.9.0 one)"
  grep -v '^  binary ' "$tap/Casks/zinne.rb" >"$work/$c.rb"
  mv "$work/$c.rb" "$tap/Casks/zinne.rb"
  tgit commit -qam "no binary lines"
  local before
  before=$(cask)
  run 0.9.1 "$(fake_dmg 0.9.1 two)"
  check $c "exit 1" test "$status" -eq 1 || return
  check $c "cask unchanged" test "$(cask)" = "$before" || return
  pass $c
}

t_missing_tap_is_created
t_old_cask_gets_cli_binary
t_old_cask_without_app_binary_refuses
t_template_clears_quarantine
t_check_refuses_before_a_build
t_update_bumps_three_lines
t_same_version_same_sha_is_noop
t_same_version_new_sha_refuses
t_force_overwrites
t_dirty_tap_refuses
t_non_git_dir_refuses
t_hand_edits_survive
t_missing_owned_line_refuses
t_usage_errors

if [ "$failures" -ne 0 ]; then
  echo "test-update-cask: $failures failed"
  exit 1
fi
echo "test-update-cask: all ok"
