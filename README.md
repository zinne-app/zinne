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

## cURL and OpenAPI

**Paste cURL.** Paste a `curl ...` command into the URL bar and it fills in the method, URL, query parameters, headers, auth and body of the current tab. The tab stays an unsaved draft. Anything the importer ignored is listed. A pasted URL that starts with the base URL of the active environment is rewritten to `{{baseUrl}}`.

**The two cURL commands.**
- *New request from cURL...* opens a new draft tab from a pasted command.
- *Copy as cURL* copies the active tab as a `curl` command, with variables resolved, inherited headers and auth applied, and file paths made absolute. When the result contains a secret value, it asks once per session: "This copies secret values in plain text."

**Import OpenAPI.** *Import OpenAPI...* turns an OpenAPI 3.0/3.1 spec (JSON or YAML) into a new collection: one folder per first tag, one request per operation with sample bodies and parameters, one environment per `servers` entry, and empty secrets under `.local/` for the security schemes. A report lists what was skipped or approximated (remote `$ref`s, OAuth2, callbacks, webhooks, cookie parameters). Swagger 2.0 is refused. Import never writes into an existing folder.

**Update from OpenAPI.** *Update from OpenAPI...* re-reads a spec (a changed file or a new version) and shows a preview before anything is written: added, changed and removed operations, new environments and secrets. Requests are matched through their `[source]` table, so renamed or moved requests still get updates. Fields you edited and the spec also changed are conflicts, and you pick mine or theirs for each. A removed operation is kept by default (only its link to the spec is dropped) or can be deleted. *Apply* is all-or-nothing: if any target file changed on disk since the preview, nothing is written, the collection reloads and the conflicting files are listed.

**The snapshot.** Import keeps a copy of the spec under `.openapi/` in the collection. It is the base of the three-way merge, so commit it with the collection.

**Vendored fixture.** The large-spec performance test uses GitHub's `api.github.com.yaml` (MIT, Copyright (c) 2020 GitHub), stored gzip'd in `crates/rc-openapi/tests/fixtures/large/` with its `LICENSE` and a `SOURCE.md`. Tests never use the network.

## Path params

**Path params.** A `:name` that starts a URL path segment is a path param: `{{baseUrl}}/users/:id`. The name is `[A-Za-z_][A-Za-z0-9_]*`, so `/x:batchGet` has no param, and neither do ports, the query or the fragment. To send a literal `:name` segment, write `%3Aname`. The **Params** tab shows a **Path** section above **Query** with one row per name in the URL. The name is read-only and the value is saved in the request's `[path_params]` table. Values may use `{{var}}`. A value is always percent-encoded as one segment (`/` becomes `%2F`, a space `%20`, and a typed `%20` is sent as `%2520`). An empty value is sent as an empty segment and flagged, but the send is not blocked. Renaming `:id` by typing over it keeps its value; deleting the whole name first drops it. OpenAPI import writes `:name` and fills in each parameter's example; collections imported earlier keep their `{{name}}` URLs.

## Performance checks

The performance checks are ignored tests. Run them in release:

```sh
cargo test --workspace --release -- --ignored --nocapture
```

The large-spec check (`cargo test --release -p rc-openapi --test perf_import -- --ignored --nocapture`) imports, loads and self-syncs the GitHub API description and prints its timings. The startup checks run the app with `RC_MEASURE_STARTUP=1`, which prints `startup_ms=<n>` and quits without writing any settings. They need a display (and, on macOS, an unlocked screen for the reopen case), and are skipped with a message otherwise. Set `RC_REQUIRE_DISPLAY=1` to make a missing display fail them instead, as the CI perf job does.
