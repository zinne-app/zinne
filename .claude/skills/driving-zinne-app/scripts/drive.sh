#!/bin/zsh
# Drive a running zinne. Every input command first checks that zinne is the
# frontmost app and refuses (exit 1) otherwise, so input never lands in
# another window. Only `front` brings zinne forward; doing that between
# inputs closes open menus and popups.
#
#   drive.sh front                       bring zinne forward, check it is
#   drive.sh bounds                      window x y width height (points)
#   drive.sh click|rclick|move X Y       mouse, screen points
#   drive.sh key CODE [MODS]             key code, MODS like "command,shift"
#   drive.sh type TEXT                   type text
#   drive.sh shot FILE [X Y W H]         screenshot (window if no box)
#   drive.sh darkest PNG X0 X1 Y0 Y1     darkest pixel in a box (image px)
#   drive.sh quit
set -e
repo=$(git -C "${0:A:h}" rev-parse --show-toplevel)
out=$repo/target/zinne-drive
input=$out/input

frontmost() { osascript -e 'tell application "System Events" to get name of first process whose frontmost is true'; }
guard() {
  local f=$(frontmost)
  [[ $f == zinne ]] || { echo "refused: frontmost app is '$f', not zinne (run: drive.sh front)" >&2; exit 1; }
}
bounds() {
  osascript -e 'tell application "System Events" to tell process "zinne" to get {position, size} of window 1' | tr -d ,
}

cmd=$1; shift || true
case $cmd in
  front)
    osascript -e 'tell application "System Events" to set frontmost of process "zinne" to true' >/dev/null
    sleep 0.5
    guard ;;
  bounds) bounds ;;
  click|rclick|move) guard; $input $cmd "$@" ;;
  key)
    guard
    if [[ -n $2 ]]; then
      mods=$(echo $2 | sed -E 's/([a-z]+)/\1 down/g')
      osascript -e "tell application \"System Events\" to key code $1 using {$mods}"
    else
      osascript -e "tell application \"System Events\" to key code $1"
    fi ;;
  type) guard; osascript -e "tell application \"System Events\" to keystroke \"$1\"" ;;
  shot)
    file=$1; shift
    if (( $# == 4 )); then box="$1,$2,$3,$4"; else box=$(bounds | tr ' ' ,); fi
    screencapture -x -R$box $file
    echo "$file  box $box (points); image pixels = 2x points on Retina" ;;
  darkest) $input darkest "$@" ;;
  quit)
    [[ -f $out/app.pid ]] && kill $(cat $out/app.pid) 2>/dev/null || true
    pkill -x zinne 2>/dev/null || true ;;
  *) sed -n '2,15p' $0 >&2; exit 2 ;;
esac
