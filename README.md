# rest-client

A fast, native desktop REST client, in the same space as Postman and Bruno, built for developers who test their own backend APIs and share collections with their team through git. It opens instantly and stays responsive even with large responses, never touches the OS keychain, has no accounts and no cloud, and never phones home. Everything is stored as plain files that work naturally with git.

## License

The app (`crates/rc-app`) is licensed under the GNU General Public License, version 3 or later ([`LICENSE-GPL`](LICENSE-GPL)). You can share and change it, but a version you distribute must stay open source under the same license.

The library crates (every other crate under `crates/`) are licensed under either of MIT ([`LICENSE-MIT`](LICENSE-MIT)) or Apache-2.0 ([`LICENSE-APACHE`](LICENSE-APACHE)), at your option, so you can use them in your own projects.

## Running

```sh
cargo run -p rc-app --release
```

The app reopens the most recent collection. Set `RC_OPEN=<dir>` to open another collection at startup instead.

### Linux

Building on Linux needs these packages (Debian/Ubuntu names):

```sh
sudo apt-get install -y pkg-config libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libfontconfig-dev libfreetype-dev
```

## Default keys

On Linux, Ctrl replaces ⌘. Every command, including those without a key, is in the command palette.

| Command | macOS | Linux |
|---|---|---|
| Send Request | `cmd-enter` | `ctrl-enter` |
| Cancel Request (request tab, while a request is running) | `escape` | `escape` |
| Save | `cmd-s` | `ctrl-s` |
| Save As | `cmd-shift-s` | `ctrl-shift-s` |
| New Request | `cmd-n` | `ctrl-n` |
| Close Tab | `cmd-w` | `ctrl-w` |
| Next / Previous Tab | `ctrl-tab` / `ctrl-shift-tab` | `ctrl-tab` / `ctrl-shift-tab` |
| Open Collection | `cmd-o` | `ctrl-o` |
| Find in Response Body (response body focused) | `cmd-f` | `ctrl-f` |
| Find Request | `cmd-p` | `ctrl-p` |
| Command Palette | `cmd-shift-p` | `ctrl-shift-p` |
| Toggle Sidebar | `cmd-b` | `ctrl-b` |
| Toggle Response Dock Side | `cmd-shift-d` | `ctrl-shift-d` |
| Switch Environment | `cmd-e` | `ctrl-e` |
| Edit Environment | `cmd-shift-e` | `ctrl-shift-e` |
| Focus URL | `cmd-l` | `ctrl-l` |
| Quit | `cmd-q` | `ctrl-q` |
| Move Up / Down (sidebar focused) | `alt-up` / `alt-down` | `alt-up` / `alt-down` |

## Performance checks

The performance checks are ignored tests. Run them in release:

```sh
cargo test --workspace --release -- --ignored --nocapture
```

The startup checks run the app with `RC_MEASURE_STARTUP=1`, which prints `startup_ms=<n>` and quits without writing any settings. They need a display (and, on macOS, an unlocked screen for the reopen case), and are skipped with a message otherwise. Set `RC_REQUIRE_DISPLAY=1` to make a missing display fail them instead, as the CI perf job does.
