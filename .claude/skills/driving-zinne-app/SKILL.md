---
name: driving-zinne-app
description: Use when asked to run, screenshot or click through the zinne desktop app (GPUI, macOS), or to confirm a UI change, colour, contrast, menu, dialog or tooltip as it really renders rather than in headless tests.
---

# Driving the zinne app

## Overview

Don't drive the real app through macOS. `crates/zinne-app/tests/visual.rs`
renders the real shell with Metal in a window that is never shown, sends
clicks and keys straight into GPUI, and reads screenshots from the rendered
texture. It needs no AppleScript, no synthetic OS events, and no
Accessibility, Automation or Screen Recording permission. It never touches
the user's screen, mouse, keyboard or focus.

Never use `osascript`, System Events, `screencapture` or CGEvent posting to
drive zinne: security tooling flags them.

```bash
cargo test -p zinne-app --test visual              # all checks; first build: 600000 ms timeout
cargo test -p zinne-app --test visual -- runner    # only checks whose name contains "runner"
ZINNE_DOCS_SHOTS=1 cargo test -p zinne-app --test visual   # also rewrite docs/mockups/screenshots/
```

PNGs land in `target/zinne-visual/`, always at 2x (1 window point = 2 image
pixels) on any display. The window is 1200 x 800 points, the size `main.rs`
opens, with no macOS title bar.

## Adding a check

Write a `fn` in `mod mac` and list it in `run()`. `open(theme, prepare)`
gives a fresh copy of `sample-api` with `local` active, a mock API that
answers every path with 200 and `{"path", "access_token"}`, and the theme
set. `prepare` can edit the copy first (e.g. remove `broken/`).

| Need | Helper |
|---|---|
| Both themes | `for (name, choice, appearance) in THEMES` |
| Click an element | `click(&mut s, "sidebar-more")` or `click(&mut s, ("runner-row", 0usize))`, by GPUI element id |
| Hover | `hover(&mut s, id)` |
| Keys | `keys(&mut s, "cmd-shift-p")`, `keys(&mut s, "down")`, through the app keymap |
| Element present, bounds | `find(&mut s, id)` → `Option<ElementSnapshot>` (`.bounds()`, `.label()`, `.value()`) |
| Model calls | `s.cx.update(\|cx\| s.model.update(cx, \|m, cx\| …))`, e.g. `set_run_data` instead of the file dialog |
| Wait for HTTP | `wait_run_done(&mut s, t)` or `wait_until(&mut s, "what", \|s\| …)` (real time, 5 s cap) |
| Screenshot | `shot(&mut s, "name", Some("mocha/runner"))`; the docs path is only written with `ZINNE_DOCS_SHOTS=1` |
| Bounds to image pixels | `px_box(bounds)` |
| Text colour | `ink(&img, box, background)`: the pixel furthest from the background, for light or dark text |

Element ids come from `.id(...)` in `crates/zinne-app/src`; `rg '"runner-'`
lists the runner's.

## Rules

- Look at every PNG before claiming a result. A blank or unchanged frame is
  a failure, not a pass. Shots are 2400 x 1600: downscale (`sips -Z 1200`)
  or crop before reading them.
- Check that a new pixel assertion can fail: break the thing it guards
  (e.g. undo the change), run it, see it fail, restore.
- Compare `ink` samples with each other, not with theme hex values;
  antialiasing makes them a little weaker than the true colour.
- Only rewrite `docs/mockups/screenshots/` when the user asks for it.

## What it can't show

Native OS pieces aren't GPUI-rendered: the file dialog behind "Select
file…", the macOS menu bar and title bar, the Dock. Set state through the
model instead (`set_run_data` for the file dialog) and say what wasn't seen.
Tooltips appear after a timer: `hover(&mut s, id)`, then
`s.cx.advance_clock(...)`.

## GPUI behaviour that looks like bugs

- Hovering a menu row also selects it, so hover and arrow keys look the same.
- The theme comes from `Settings::theme` when the shell opens; setting it on
  `App` before opening is overwritten.
