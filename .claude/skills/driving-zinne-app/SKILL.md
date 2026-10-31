---
name: driving-zinne-app
description: Use when asked to run, launch, screenshot or click through the zinne desktop app (GPUI, macOS), or to confirm a UI change, colour, contrast, menu, dialog or tooltip in the real app rather than in tests.
---

# Driving the zinne app

## Overview

zinne is a GPUI app: AppleScript `click at` never reaches it, and keystrokes
go to whatever app is frontmost. These scripts post real mouse events and
refuse any input unless zinne is frontmost.

Run everything through `zsh`, from the repo root. Shell variables don't
carry between tool calls, so set `D` in each call:

```bash
zsh .claude/skills/driving-zinne-app/scripts/launch.sh   # builds first: give it a 600000 ms timeout
D=.claude/skills/driving-zinne-app/scripts/drive.sh
zsh $D front                                   # once, before the first input
zsh $D click 379 150                           # screen points (here: the sidebar's "…" button)
zsh $D shot target/zinne-drive/menu.png        # whole window
zsh $D quit                                    # always, when done
```

`launch.sh DIR` opens a collection you choose. Without DIR it opens a fresh
temp copy of `crates/zinne-core/tests/fixtures/sample-api` (two environments,
one broken request), so the repo's files are never edited.

## Quick reference

| Need | Command |
|---|---|
| Window position and size | `zsh $D bounds` → `x y w h` |
| Left / right click, hover | `zsh $D click X Y`, `zsh $D rclick X Y`, `zsh $D move X Y` |
| Key | `zsh $D key 53` (Esc), `125` Down, `126` Up, `36` Return, `48` Tab |
| Shortcut | `zsh $D key 14 command` (⌘E), `zsh $D key 35 command,shift` (⇧⌘P) |
| Type text | `zsh $D type 'hello'` |
| Screenshot a box | `zsh $D shot FILE X Y W H` (points) |
| Text colour in a screenshot | `zsh $D darkest FILE X0 X1 Y0 Y1` → `#rrggbb` (image pixels, X1/Y1 exclusive) |

## Coordinates

- Input takes **screen points**. Screenshots are **2× points** (Retina).
- A pixel `(px, py)` in a shot of box `(X, Y, …)` is the point
  `(X + px/2, Y + py/2)`. If the image viewer says it was shown downscaled,
  scale back to original pixels first.
- Find targets by shooting the whole window (`zsh $D shot FILE`), then
  crop to the area you need. Take a fresh shot after every action; don't
  reuse coordinates from another run, the window can move.

## Rules

- `zsh $D front` only before the first input. Calling it again between inputs
  re-activates the app and closes an open menu or popup.
- An input refused with `frontmost app is …` means the user switched
  windows: run `zsh $D front` once and redo the step, never bypass the guard.
- Look at every screenshot before claiming a result. A blank or unchanged
  frame is a failure, not a pass.
- `zsh $D quit` at the end, also after a failure.

## GPUI behaviour that looks like bugs

- Tooltips hide on mouse-down but return after the hover delay while the
  pointer stays put. `zsh $D move` away before a shot.
- Hovering a menu row also selects it, so hover and arrow keys look the same.
- The app writes `~/.config/zinne/settings.toml`: every launch adds the
  collection to `recent_collections`; the theme is `theme = "latte"` etc.
  Switch themes with the command palette ("Theme: …"), not by editing it.
- To compare contrast, sample the darkest pixel of a glyph with `darkest`
  on a shot of the state you are checking. Pad the box a few pixels around
  the glyph, keeping other text out. Antialiasing makes the result a little
  lighter than the true colour, so compare samples with each other, not
  with theme hex values.

## Common mistakes

| Mistake | Fix |
|---|---|
| `target/debug/zinne-app` | The binary is `target/debug/zinne` (`launch.sh` runs it) |
| `osascript … click at {x, y}` | Doesn't reach GPUI; use `zsh $D click` |
| Raw `osascript keystroke` | Unguarded: types into the browser if zinne lost focus; use `zsh $D key`/`type` |
| Second launch while running | `launch.sh` refuses; `zsh $D quit` first |
