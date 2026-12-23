# Zinne

[![Donate with PayPal](https://img.shields.io/badge/Donate-PayPal-00457C?logo=paypal&logoColor=white)](https://paypal.me/hieunt308)

A fast, native desktop REST client, in the same space as Postman and Bruno, built for developers who test their own backend APIs and share collections with their team through git. It opens instantly and stays responsive even with large responses, never touches the OS keychain, has no accounts and no cloud, and never phones home. Everything is stored as plain files that work naturally with git.

## License

The app and the headless CLI (`crates/zinne-app`, `crates/zinne-cli`) are licensed under the GNU General Public License, version 3 or later ([`LICENSE-GPL`](LICENSE-GPL)). You can share and change them, but a version you distribute must stay open source under the same license.

The library crates (every other crate under `crates/`) are licensed under either of MIT ([`LICENSE-MIT`](LICENSE-MIT)) or Apache-2.0 ([`LICENSE-APACHE`](LICENSE-APACHE)), at your option, so you can use them in your own projects.

The patched copies of gpui-kit crates under `vendor/` stay under their own Apache-2.0 license; see [`vendor/README.md`](vendor/README.md).

Contributions are welcome; commits must be signed off under the Developer Certificate of Origin. See [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Downloads

Each [release](https://github.com/zinne-app/zinne/releases) has the app and the headless CLI for macOS (Apple Silicon, `.dmg`), Windows (x64, `.zip`) and Linux (x64, `.tar.gz`). The builds aren't signed, so the first launch needs one extra step:

- **macOS:** open the `.dmg` and drag Zinne to Applications. If macOS says it can't verify the developer, open System Settings → Privacy & Security and click **Open Anyway**.
- **Windows:** unzip and run `zinne.exe`. If SmartScreen says "Windows protected your PC", click **More info → Run anyway**.
- **Linux:** unpack and run `./zinne`. It needs the X11/Wayland and font libraries most desktops already have (`libxkbcommon`, `libxcb`, `fontconfig`, `freetype`).

To build it yourself instead, see below.

## Running

```sh
cargo run -p zinne-app --release
```

The app reopens the most recent collection. Set `ZINNE_OPEN=<dir>` to open another collection at startup instead.

### Linux

Building on Linux needs these packages (Debian/Ubuntu names):

```sh
sudo apt-get install -y pkg-config libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libfontconfig-dev libfreetype-dev
```

## Installing on macOS

With Homebrew, on an Apple Silicon Mac:

```sh
brew tap zinne-app/zinne
brew trust --cask zinne-app/zinne/zinne   # Homebrew 7 refuses casks from untrusted taps
brew install --cask zinne
```

The cask downloads the `.dmg` from the latest [release](https://github.com/zinne-app/zinne/releases). The app isn't signed with a Developer ID (it's ad-hoc signed), so the cask removes the quarantine flag Homebrew sets, and Gatekeeper doesn't block it. It installs the app into `~/Applications`, so no `sudo` is needed. `brew upgrade --cask zinne` updates it once a new release is in the tap.

The cask also links the `zinne` command and the headless [`zinne-cli`](#headless-cli) into Homebrew's `bin`; both live inside `Zinne.app`. `brew uninstall --cask zinne` removes the app and both commands. `brew uninstall --zap --cask zinne` also deletes `~/.config/zinne` (settings) and `~/.local/share/zinne` (history).

An app opened from Finder, the Dock or Spotlight doesn't get your shell's environment variables. `ZINNE_OPEN`, `XDG_CONFIG_HOME`/`XDG_DATA_HOME` and `HTTP(S)_PROXY`/`NO_PROXY` only take effect when you start it with the `zinne` command. The "System" proxy setting reads only those variables, not the macOS proxy settings or PAC files, so an app opened from the Dock connects directly.

### Releasing

1. Bump `version` in the root `Cargo.toml` and commit. Homebrew won't upgrade to a version it already has.
2. Tag and push: `git tag -a v<version> -m "Zinne <version>" && git push origin v<version>`. The Release workflow builds the macOS `.dmg`, the Windows `.zip` and the Linux `.tar.gz`, and publishes them as a GitHub Release. It stops without publishing if the tag doesn't match `Cargo.toml`.
3. Once the release is published, run `scripts/update-cask.sh`. It downloads the release's `.dmg`, points the cask in the tap at it with its sha256, and commits there; it never pushes. It refuses a tap with uncommitted changes, and a cask that already has this version with another `.dmg` unless you pass `--force`. The tap is the clone of [`zinne-app/homebrew-zinne`](https://github.com/zinne-app/homebrew-zinne) in `~/homebrew-zinne`; set `ZINNE_TAP_DIR` to use another one.
4. Push the tap (`git -C ~/homebrew-zinne push`), then `brew update && brew upgrade --cask zinne`. Homebrew warns that "zinne's signer changed so macOS may prompt at next launch". Every ad-hoc build has a new signature, and the app still opens.

`scripts/check-bundle.sh` builds the bundle into a temporary directory and checks the app inside the mounted `.dmg`: layout, `Info.plist`, arm64, the signatures, `zinne-cli --version`, and a startup run under a throwaway home folder. It needs an unlocked screen. `scripts/test-update-cask.sh` tests the cask updates against throwaway taps.

## Default keys

On Linux, Ctrl replaces ⌘. Every command, including those without a key, is in the command palette. **Run Collection…** and **Run Folder…** have no key; see [Collection runner](#collection-runner).

| Command | macOS | Linux |
|---|---|---|
| Send Request | `cmd-enter` | `ctrl-enter` |
| Cancel Request (request tab, while a request is running) | `escape` | `escape` |
| Save | `cmd-s` | `ctrl-s` |
| Save As… | `cmd-shift-s` | `ctrl-shift-s` |
| New Request | `cmd-n` | `ctrl-n` |
| Close Tab | `cmd-w` | `ctrl-w` |
| Next / Previous Tab | `ctrl-tab` / `ctrl-shift-tab` | `ctrl-tab` / `ctrl-shift-tab` |
| Open Collection… | `cmd-o` | `ctrl-o` |
| Find in Response Body (response body focused) | `cmd-f` | `ctrl-f` |
| Toggle Word Wrap (response body focused; any time from the palette) | `alt-z` | `alt-z` |
| Suggest (GraphQL query focused) | `ctrl-space` or `cmd-i` | `ctrl-space` |
| Find Request | `cmd-p` | `ctrl-p` |
| Command Palette | `cmd-shift-p` | `ctrl-shift-p` |
| Toggle Sidebar | `cmd-b` | `ctrl-b` |
| Toggle Response Dock Side | `cmd-shift-d` | `ctrl-shift-d` |
| Toggle Recent (sidebar) | `cmd-shift-h` | `ctrl-shift-h` |
| Switch Environment | `cmd-e` | `ctrl-e` |
| Edit Environments… | `cmd-shift-e` | `ctrl-shift-e` |
| Focus URL | `cmd-l` | `ctrl-l` |
| Quit | `cmd-q` | `ctrl-q` |
| Move Up / Down (sidebar focused) | `alt-up` / `alt-down` | `alt-up` / `alt-down` |

## OAuth 2.0

The **OAuth 2.0** auth type supports the client credentials, authorization code (with PKCE) and password grants, and refresh tokens. Pick the **Grant type**, then fill in the fields it shows: the token URL, client ID, client secret (normally a `{{clientSecret}}` secret variable, optional for public clients) and optional scopes, and whether the credentials go in a Basic auth header (the default) or in the request body. Like other auth types, it can be set on a folder or the collection and inherited.

Keys per grant. `grant` defaults to `client_credentials` when missing, so existing files are unchanged. Keys that don't belong to the chosen grant are rejected.

| Key | Grant | Notes |
|---|---|---|
| `grant` | all | `client_credentials`, `authorization_code` or `password` |
| `token_url`, `client_id`, `client_secret`, `client_auth`, `scope` | all | `client_auth` is `basic` (default) or `body` |
| `auth_url` | authorization code | the authorization endpoint |
| `redirect_uri` | authorization code | optional, default `http://127.0.0.1:0/callback` |
| `pkce` | authorization code | optional, on by default; written only when `false` |
| `username`, `password` | password | |

```toml
[auth]
type = "oauth2"
grant = "client_credentials"
token_url = "{{baseUrl}}/oauth/token"
client_id = "{{clientId}}"
client_secret = "{{clientSecret}}"
scope = "read write"   # optional
client_auth = "body"   # optional; "basic" is the default
```

```toml
[auth]
type = "oauth2"
grant = "authorization_code"
auth_url = "https://login.example.com/authorize"
token_url = "https://login.example.com/oauth/token"
client_id = "{{clientId}}"
scope = "openid profile orders:read"
redirect_uri = "http://127.0.0.1:8765/callback"   # optional
```

**Authorization code.** When a request needs a token, pressing Send (or Run, or **Get new token**) opens your system browser at the sign-in page and the response pane waits ("Waiting for sign-in in your browser…"; Cancel stops it). Zinne never opens the browser on its own. The provider redirects back to a loopback address on your machine, the browser shows "Signed in. You can close this tab", and the request is sent with the new token. A sign-in that gets no answer within 5 minutes fails. The default redirect URI is `http://127.0.0.1:0/callback`, where port `0` means any free port, which suits providers that accept any loopback port. For a provider that needs the exact redirect URI registered, set `redirect_uri` with a fixed port, such as `http://127.0.0.1:8765/callback`, and register that URI. The note under the fields shows the URI to register. PKCE is on by default (untick **PKCE** to turn it off). Only loopback redirect URIs are supported.

**Refresh tokens.** When a token has expired and the provider gave a refresh token, Zinne uses it for a new access token without opening the browser. If the refresh fails, the full grant runs again. A 401 response drops the access token only, so the next send refreshes.

The token is fetched after the pre-request scripts run, so a script can set the variables it uses. It is sent as `Authorization: Bearer <token>`, unless the request already has an enabled `Authorization` header. Tokens and refresh tokens are kept in memory only, never written to disk, and a token is reused until 30 seconds before its `expires_in`. The tokens, the authorization code, the password and the client secret are masked like any secret. The token calls are listed in the Timeline under "Script requests". If the token request fails, the request is not sent and the error says why. *Copy as cURL* copies such a request without the token.

Under the fields, a status line shows the state for the active environment: "No token", "Token expires in 42 min · refresh token held", "Token held (no expiry given)" or "Signing in in your browser…". **Get new token** runs the grant now without sending the request, ignoring any held token, and **Clear token** drops the access and refresh tokens. A request that inherits OAuth 2.0 shows the inherited settings read-only with the same status line and buttons. In the collection runner, the first request that needs a sign-in opens the browser and the run waits for it; later requests reuse the token.

`zinne-cli` fetches tokens the same way, once per run, for client credentials and password. It does not support the authorization code grant, because it can't open a browser: a request that needs a sign-in fails with a message saying so, and the run carries on. Use the password or client credentials grant, or set the `Authorization` header from an environment variable.

## Digest and AWS Signature

**Digest Auth** (`type = "digest"`) takes a username and password. The request goes out once without credentials; when the server answers 401 with a Digest challenge, Zinne sends it again with the answer. The response pane shows the second response, and its time covers both. MD5, SHA-256 and SHA-512-256 are supported, with their `-sess` variants, `qop` `auth` and `auth-int`, and older servers that send no `qop`. A server that doesn't ask for Digest just gets the plain request.

**AWS Signature** (`type = "aws-sigv4"`) signs the request with AWS Signature Version 4, in headers.

```toml
[auth]
type = "aws-sigv4"
access_key = "{{awsAccessKeyId}}"
secret_key = "{{awsSecretAccessKey}}"
session_token = "{{awsSessionToken}}"   # optional, for temporary credentials
region = "eu-west-1"
service = "s3"
```

`service` is the name AWS signs with, which isn't always the first part of the host: `execute-api` for API Gateway, `ses` for `email.*`, `bedrock` for `bedrock-runtime.*`. The keys come from these fields only; Zinne doesn't read `~/.aws` or the AWS environment variables. The request is signed as it is sent, after variables, params and the body are filled in, and a `+` in the query is sent as `%20`, which is how AWS reads a space. An `X-Amz-Date` or `X-Amz-Content-Sha256` header of your own (`UNSIGNED-PAYLOAD`, say) is used as it is. Presigned URLs and Signature Version 4A aren't supported.

Both can be set on a folder or the collection and inherited, and both step aside for an enabled `Authorization` header. A redirect to the same origin is answered or signed again; a redirect to another origin gets no credentials. The Timeline shows the headers that were added. *Copy as cURL* writes `--digest` or `--aws-sigv4`, and pasting such a command fills the fields in.

## cURL and OpenAPI

**Paste cURL.** Paste a `curl ...` command into the URL bar and it fills in the method, URL, query parameters, headers, auth and body of the current tab. The tab stays an unsaved draft. Anything the importer ignored is listed. A pasted URL that starts with the base URL of the active environment is rewritten to `{{baseUrl}}`.

**The two cURL commands.**
- *New request from cURL...* opens a new draft tab from a pasted command.
- *Copy as cURL* copies the active tab as a `curl` command, with variables resolved, inherited headers and auth applied, and file paths made absolute. When the result contains a secret value, it asks once per session: "This copies secret values in plain text."

**Import OpenAPI.** *Import OpenAPI...* turns an OpenAPI 3.0/3.1 spec (JSON or YAML) into a new collection: one folder per first tag, one request per operation with sample bodies and parameters, one environment per `servers` entry, and empty secrets under `.local/` for the security schemes. A report lists what was skipped or approximated (remote `$ref`s, OAuth2 security schemes, callbacks, webhooks, cookie parameters). Swagger 2.0 is refused. Import never writes into an existing folder.

**Update from OpenAPI.** *Update from OpenAPI...* re-reads a spec (a changed file or a new version) and shows a preview before anything is written: added, changed and removed operations, new environments and secrets. Requests are matched through their `[source]` table, so renamed or moved requests still get updates. Fields you edited and the spec also changed are conflicts, and you pick mine or theirs for each. A removed operation is kept by default (only its link to the spec is dropped) or can be deleted. *Apply* is all-or-nothing: if any target file changed on disk since the preview, nothing is written, the collection reloads and the conflicting files are listed.

**The snapshot.** Import keeps a copy of the spec under `.openapi/` in the collection. It is the base of the three-way merge, so commit it with the collection.

**Vendored fixture.** The large-spec performance test uses GitHub's `api.github.com.yaml` (MIT, Copyright (c) 2020 GitHub), stored gzip'd in `crates/zinne-openapi/tests/fixtures/large/` with its `LICENSE` and a `SOURCE.md`. Tests never use the network.

## GraphQL

Pick **GraphQL** as the body type to get a query editor, a JSON variables editor and an operation name. The request is sent as `{"query", "variables", "operationName"}` with `Content-Type: application/json`; blank variables and a blank operation name are left out. Use the POST method: Zinne doesn't change it for you.

```toml
[body]
type = "graphql"
query = '''
query Users($limit: Int) {
  users(limit: $limit) { id name }
}'''
variables = '{"limit": {{limit}}}'   # optional
operation = "Users"                  # optional
```

`{{var}}` works in all three fields. Variables are kept as text, so an unquoted `{{limit}}` can stand for a number. Once resolved they must be a JSON object, or the request isn't sent. Postman imports, pasted cURL commands and scripts (`pm.request.body.graphql`) use the same body type. Versions of Zinne without GraphQL support can't open a request saved with it.

**Schema.** *Fetch schema* asks the endpoint for its schema with an introspection query; nothing is sent until you press it. It goes out like the request itself, with its URL, headers, auth and pre-request scripts in the active environment, but always as POST. Post-response scripts, asserts and captures don't run, what the scripts set is dropped, and it isn't recorded in history. The schema is kept in `.local/graphql/`, which is never committed, and is found again the next time you open a request to the same URL. Environments that share a URL share the schema. *Refresh schema* fetches it again; if that fails, the old one stays.

For an endpoint that refuses introspection, choose **Use a Schema File…** in the `…` menu beside the button. It takes a schema in GraphQL's own language (`schema.graphql`, `.graphqls`, `.gql`) or an introspection result as JSON. The file is read again when Zinne starts, or when you press *Reload file*. The choice is kept in `.local/`, so each teammate makes their own.

**Browse.** *Browse* opens the schema to read: its operations and types, then each type's fields, arguments, values and where it is returned. Search covers every type, field and enum value; `Type.field` narrows it. The arrow keys and Enter work from the search box.

**Autocomplete and docs.** With a schema, the query editor suggests fields, arguments, enum values, types, fragments, directives and declared `$variables` as you type; deprecated ones are struck through. Press Enter to take one and Escape to close the menu. `ctrl-space`, or `cmd-i` on macOS, opens it without typing. Point at a name for its type and description. Without a schema only keywords and what the query itself declares are suggested.

**Errors.** Mistakes are underlined once you stop typing, and the first one is shown above the editor; click it to go there, or point at an underline for its message. Syntax is always checked. With a schema, so are names, arguments, value types, variables and fragments, and a variable that must have a value but isn't in the variables JSON is a warning. `{{var}}` is never an error, but where one stands for whole fields or arguments, the query isn't checked at all. None of this stops a request from being sent.

**Subscriptions.** When the operation is a `subscription`, **Send** becomes **Subscribe**: Zinne opens a WebSocket to the same URL (`https` as `wss`), whatever the method, and each result shows in the response pane's **Messages** tab as it arrives. The request ends when the server completes it or you press **Disconnect**; the Send shortcut starts it over. If the server uses another address for subscriptions, put that in the URL. Any GraphQL operation sent to a `ws://` or `wss://` URL goes this way.

Both protocols in use are spoken, and the server picks: `graphql-transport-ws` and the older `graphql-ws`. For a server that needs just one, set the `Sec-WebSocket-Protocol` header yourself. Headers and auth go out with the handshake, but many servers look for the token in the **connection params** instead:

```toml
[body]
type = "graphql"
query = "subscription { orderAdded { id } }"
connection = '{"authorization": "Bearer {{token}}"}'   # optional
```

A collection run and `zinne-cli` only check that the connection opens. *Copy as cURL* gives the plain HTTP request, as cURL can't subscribe. For a server that offers subscriptions over server-sent events instead (`graphql-sse`'s "distinct connections" mode), add an `Accept: text/event-stream` header: the operation then goes out as an ordinary `POST`, and its results show as [events](#server-sent-events). Subscriptions over multipart responses aren't supported.

## WebSocket

Pick `WS` as the method, or type a `ws://` or `wss://` URL, and **Send** becomes **Connect**. An `http` URL works too, so `{{baseUrl}}/events` can be shared with the other requests. Params, headers, auth, cookies, the proxy, TLS settings and scripts apply to the handshake as to any request; put subprotocols in a `Sec-WebSocket-Protocol` header. If the server refuses, its answer shows as a normal response.

The **Messages** sub-tab holds the messages to send, saved with the request:

```toml
method = "WS"
url = "wss://example.com/orders"

[[message]]
name = "Subscribe"            # optional
type = "json"                 # text (default), json, or binary (Base64)
content = '{"type": "subscribe", "room": "{{room}}"}'
```

Once connected, **Send** next to the message, or the Send shortcut, sends the selected one with its variables filled in from the current environment. JSON is sent exactly as written, not checked. The response pane's **Messages** tab lists what was sent and received with a filter; click a row to see the whole message, search it, copy it or save it. Secrets are masked in sent messages but not in received ones, as with response bodies. The list keeps the newest 10,000 entries, up to 50 MB, for as long as the tab is open. It is never written to disk; History keeps the handshake, and the request as written with its secrets masked.

**Disconnect** or closing the tab closes the connection. Zinne doesn't reconnect by itself. In a collection run and in `zinne-cli`, a WebSocket request connects, runs its scripts, asserts and captures against the handshake (`res.status` is 101), and closes without sending its messages.

Not supported: Socket.IO, message compression, plain `ws://` through an HTTP proxy that doesn't pass upgrades on (`wss://` goes through any proxy), and scripts or asserts on messages. A message over 64 MB ends the connection. *Copy as cURL* copies the handshake only.

## Server-sent events

When a successful response has the type `text/event-stream`, its events show in the response pane's **Messages** tab as they arrive, with the type each one names. There is nothing to set up, though some servers only stream when asked with an `Accept: text/event-stream` header or a field in the body. Click an event to see its data in full, formatted when it is JSON, and its id.

The request runs until the server ends the stream or you press **Disconnect** (or Escape), and keeps no time limit once the stream has opened: the timeout covers the wait for that. Then the response is complete, whoever ended it: scripts, asserts and captures run once, over the whole body, and History keeps it like any other. If the connection breaks off, the request fails, and the events that arrived stay in **Messages**. The body keeps the first 50 MB of a stream; **Messages** keeps the newest 10,000 entries, up to 50 MB.

A collection run and `zinne-cli` don't follow a stream. They read it to its end, within the request's timeout, so one that never ends fails with a timeout.

Zinne doesn't reconnect by itself: `retry` is ignored, and to resume, set a `Last-Event-ID` header yourself. As the standard has it, an event the stream ends in the middle of isn't shown, but its text is in the body.

## gRPC

Pick `GRPC` as the method, or type a `grpc://` or `grpcs://` URL. A URL without a scheme (`localhost:50051`), `http://` and `grpc://` are plaintext; `https://` and `grpcs://` use TLS. Unary, server streaming, client streaming and bidirectional methods all work.

```toml
method = "GRPC"
url = "localhost:50051"

[grpc]
method = "shop.v1.Orders/GetOrder"
protos = ["protos/shop/v1/orders.proto"]   # optional
import_paths = ["protos"]                  # optional

[[message]]
type = "json"
content = '{"id": "{{orderId}}"}'
```

**Services.** By default Zinne asks the server for its services by reflection (`v1`, then `v1alpha`), when you press **Fetch Services** or send a call. The question goes out with the request's headers, auth and pre-request scripts. The answer is kept in `.local/grpc/`, which is never committed; **Refresh Services** asks again. For a server without reflection, choose **Add .proto Files…** in the `…` menu, and **Add Import Folders…** if they import files from elsewhere. Paths inside the collection are saved relative to it, so they work for your teammates.

**Method and messages.** Choose the method from the menu, or type it. Messages are JSON with the field names of the `.proto` file, or their camelCase form, and `{{vars}}`; **Replace with Example** fills in every field the message can have. A method that takes one message gets the first. Headers are sent as metadata; a name ending in `-bin` takes Base64. Bearer, Basic, OAuth 2.0 and API key in a header work as they do elsewhere.

**Response.** The status is gRPC's own: `0 OK`, `5 NOT_FOUND` and so on, and `res.status` is that number in scripts and asserts. The body is the reply as JSON, or an array of the replies when the server streams. 64-bit numbers are strings, as JSON has it for Protobuf. A call that fails before any reply has its `code`, `status`, `message` and `details` as the body. **Headers** lists the metadata from both the start and the end of the call.

**Streaming.** Replies show in the response pane's **Messages** tab as they arrive. When the method takes a stream, **Send** becomes **Start**: once started, **Send** next to a message sends that one, and **Finish** tells the server there are no more. The call runs until the server ends it or you press **Disconnect**, which gives `1 CANCELLED`. Then scripts, asserts and captures run once, over all the replies. A collection run and `zinne-cli` send every saved message and read the answer to its end.

**Timeout.** One set on the request is a deadline for the whole call and is told to the server. The default one covers a stream only until it begins, except in a collection run.

*Copy as cURL* gives a `grpcurl` command instead, as cURL can't make the call. Not supported: Digest and AWS Signature auth, an API key in the query, gRPC-Web, and sending compressed messages (compressed replies are read, with gzip). Plaintext calls don't go through the proxy; calls over TLS do.

## Cookies

Each collection has its own cookie jar. Cookies that servers set go in it and are sent back with later requests, by the rules browsers follow for domain, path, expiry and `Secure`. WebSockets and `pm.sendRequest` use the same jar; gRPC calls don't use it.

**Cookies…**, in the sidebar's gear menu and the palette, lists the jar, with a filter. Click a cookie to change it, or press **New Cookie** to add one: it starts with the host of the active request. The domain can be typed as a host, as `.example.com` for its subdomains too, or as a whole URL. The expiry is a local date or date and time, or blank for a session cookie. Enter saves the cookie and Escape leaves it as it was; **Done** saves what you were changing. `Secure` cookies are also sent without TLS to this computer (`localhost`, `127.0.0.1`), as in browsers.

The jar is kept in memory only: it is empty again when the collection is closed or Zinne quits. Values aren't masked in the dialog, and `{{vars}}` aren't filled in; to send a variable, set a `Cookie` header on the request, which is sent in place of the jar's cookies.

## Path params

**Path params.** A `:name` that starts a URL path segment is a path param: `{{baseUrl}}/users/:id`. The name is `[A-Za-z_][A-Za-z0-9_]*`, so `/x:batchGet` has no param, and neither do ports, the query or the fragment. To send a literal `:name` segment, write `%3Aname`. The **Params** tab shows a **Path** section above **Query** with one row per name in the URL. The name is read-only and the value is saved in the request's `[path_params]` table. Values may use `{{var}}`. A value is always percent-encoded as one segment (`/` becomes `%2F`, a space `%20`, and a typed `%20` is sent as `%2520`). An empty value is sent as an empty segment and flagged, but the send is not blocked. Renaming `:id` by typing over it keeps its value; deleting the whole name first drops it. OpenAPI import writes `:name` and fills in each parameter's example; collections imported earlier keep their `{{name}}` URLs.

## Response body

**Filter.** A JSON body has a **Filter** field beside Search that takes a JSONPath query (RFC 9535): `$.items[*].id`, `$..email`, `$.items[?@.price > 10].name`. The leading `$` can be left out (`items[0]`, `.items[0]`). The matches are shown as a JSON array in place of the body, with a count. Search and Copy work on the filtered result, while *Save…* still saves the response as received. A bad path, or a body that isn't valid JSON, shows the whole body with the error. The filter stays when you send again, so you can watch one field across sends. The filtered result is the body re-serialised, so numbers too large for a 64-bit integer or a double lose precision, and float text is normalised (`1.10` shows as `1.1`).

**Preview.** PNG, JPEG, GIF and WebP bodies are recognised from their first bytes, and SVG, BMP, ICO and TIFF from their content type. They are drawn in the Body tab, scaled down to fit, with the format and size above them. An HTML page (`text/html`) is still shown as source, plus an **Open in Browser** button. A PDF gets **Open in Viewer**. Either button writes the body to a new file under the system temp folder (`zinne-preview/`) and opens it with the default app. The page is opened as received, so the browser loads any remote resources it links to.

## Collection runner

**Starting a run.** Right-click a collection root or a folder in the sidebar and choose **Run…**, or use the palette's **Run Collection…** or **Run Folder…** (the folder of the focused sidebar row, or of the active request). A tab titled `▶ Run: <folder>` opens, or is focused if that folder already has one. Nothing runs until you press **▶ Run** (`cmd-enter` / `ctrl-enter`). **Cancel** (`escape`, with the runner view focused: click inside it first) stops the run. Closing the tab mid-run cancels it without asking, and results are gone when the tab closes.

**What runs.** Every saved request under the folder, depth-first, in sidebar order. Only the saved file runs: unsaved edits and new drafts are ignored. Files listed under the sidebar's Problems are skipped, and so is a whole subfolder whose `_folder.toml` is broken. Both are reported on a `Skipped N files with errors` line. Each step is a normal Send: inheritance, scripts, asserts, captures, masking and history all behave the same.

**Pass and fail.** A step fails if a test or assert fails, the request can't be prepared, the send fails (timeout, connect, TLS, redirects) or a script fails. Otherwise it passes, including a 4xx or 5xx with no tests, as in Postman. Unresolved `{{vars}}` show a warning badge but don't fail a step. **Stop on first failure** (off by default) ends the run at the first failed step. An empty folder shows `No requests in this folder` and Run is disabled. Keep variable values, Stop on first failure, the data file, Iterations and Delay are remembered per runner tab while it is open and are not saved. Click a row to see that step's Body, Headers, Tests, Timeline and Console in the panel on the right; until you click, it follows the newest step.

**Keep variable values** (on by default). Variable changes from one step are visible to the next. When the run ends (finished, stopped or cancelled), the net changes are saved: a name whose final value differs from its start is set, one removed is unset, and one set and then put back is left alone. Names the run didn't change keep whatever you did elsewhere. Switched off, all changes are discarded. `pm.variables.set` values last for one step only.

**`pm.setNextRequest(name)`.** In a pre or post script, the last call in a step wins. A name jumps to the first request in run order with exactly that name, `null` stops the run, and an unknown name stops it with `setNextRequest: no request named "X" in this run`. With more than one iteration, both end only the current iteration (see below). There is no loop guard: Cancel ends an endless loop. A normal Send ignores the call. Matching by Postman request ID isn't supported.

**History and memory.** Every step that reached the network is recorded in the sidebar's Recent list, with the same masking as a Send, but not in the per-request session History tabs, so a long run can't push your own sends out of their budget. A runner tab keeps every row, and the response bodies of the newest 200 MB of steps; an older step shows `Body not kept` in place of its body.

**Not supported yet:** exporting results from the app. To run headless with reports, see [Headless CLI](#headless-cli).

### Data files and iterations

**Choosing a file.** Under the runner's options, **Select file…** picks a CSV or JSON file. The type comes from the extension (`.csv` or `.json`, any case). The picker doesn't filter by extension, and any other file shows `Can't use this file: only .csv and .json files are supported`. Once chosen, the line shows the file name, `CSV · N rows` or `JSON · N rows`, a **Preview** toggle (a table of the first 10 rows, header row = variable names, scrolling sideways, long cells cut) and ✕ to clear it. The file is read when chosen and read again when you press Run; the run uses that copy, so editing the file mid-run changes nothing. A run never writes the data file.

**File rules.**
- **CSV:** comma separator, the first row is the header (the variable names), double-quoted fields with `""` escapes and line breaks inside quotes, UTF-8 with or without a BOM, LF or CRLF. Every value is a string. Blank lines are skipped. A row with fewer values than the header gets empty strings for the rest; a row with more is an error. An empty or duplicate column name is an error.
- **JSON:** a top-level array of objects; the keys are the variable names. Anything else is an error.
- Files over 20 MB are refused. An empty file, or a header with no rows, shows `No rows in this file`.

A file that can't be used shows `Can't use this file: <reason>` under the picker (for example `row 4 has 5 values but the header has 3`, or `the file is not valid UTF-8`), and **▶ Run** stays disabled until you choose a working file or clear it. If the file has become invalid or disappeared by the time you press Run, the run doesn't start and the line shows why.

**Iterations.** The whole run plan runs once per iteration, from its first request. Choosing a file sets **Iterations** to its row count; you can change it afterwards, and clearing the file leaves it as it is. The minimum is 1: an empty field, 0 or text counts as 1. Iteration `k` uses row `k`; when there are more iterations than rows, the extra iterations reuse the last row, as in Postman and Newman. Without a file, each iteration runs the plan unchanged. Variable changes carry from one iteration to the next, and Keep variable values saves the net changes once, when the whole run ends.

**Values in requests.** During an iteration, the row's values are a variable layer above the environment and collection values (and their runtime values) and below `pm.variables.set`, which is Postman's order. `{{name}}` resolves through it everywhere a request is interpolated, including column names with spaces such as `{{user name}}`. CSV values are used as they are; JSON strings as they are, numbers and booleans as their JSON text, `null` as an empty string, objects and arrays as compact JSON. Writes never change the row: after `pm.environment.set("x", …)`, `{{x}}` still gives the row's `x` for the rest of that iteration.

**Scripts.** `pm.iterationData` reads the current row: `get(name)` (JSON values keep their type, CSV values are strings, `undefined` when the column is missing), `has(name)`, `toObject()`, `toJSON()` and `replaceIn(text)` (replaces `{{name}}` from the row only). The legacy `data` object (`data.name`, `data["user name"]`) is a copy of the row. `pm.variables.get` and `pm.variables.replaceIn` see the row in its priority place. `pm.info.iteration` is the 0-based iteration and `pm.info.iterationCount` the number of iterations. In a normal Send they are 0 and 1, and `pm.iterationData` is empty. There is no `pm.iterationData.set`.

**Flow.** `pm.setNextRequest(null)` and an unknown name end the current iteration; the next one starts at the first request. A jump by name stays within the iteration. Stop on first failure and Cancel end the whole run. **Delay (ms)** (default 0) waits that long after each request when another one follows, in the same iteration or the next, and not after the last. Cancel during a delay stops at once.

**Results.** With more than one iteration, the header adds ` · N iterations`, the progress line reads `Iteration 2 of 3 · Running 4 of 5…`, the summary counts every step of every iteration and adds ` · N iterations`, and the list has an `Iteration N` row before each iteration's steps. That row adds ` · stopped by pm.setNextRequest(null)` or the unknown-name message when a script ended the iteration early. When the last iteration ends that way, the summary shows that stop reason too; earlier iterations ending that way leave the summary as finished, with the note on the iteration's row only.

**Secrets.** A data column whose name the active environment declares secret is masked like any secret, in results, console and history, and its values in the Preview. Other data values are not secrets, as in Postman.

**Not supported:** Postman cloud datasets and their iteration modes, other delimiters (TSV, semicolon), and remembering the file after the tab closes.

## Headless CLI

`zinne-cli` runs a collection, or one folder of it, without the app, for CI. It is its own binary, so it doesn't need a display or GPUI's system libraries.

```sh
cargo build -p zinne-cli --release        # target/release/zinne-cli (the Homebrew cask also installs it)

zinne-cli run path/to/collection --env dev \
  --secret apiKey \
  --reporter junit --out reports/junit.xml \
  --reporter json  --out reports/run.json
```

Each step is run exactly as the app's runner runs it: the same order, inheritance, scripts (`pm.sendRequest` included), asserts, captures, `pm.setNextRequest`, data files and iterations. The terminal shows one line per step with what failed under it, then a summary.

| Option | |
|---|---|
| `--folder <path>` | Run only this folder, e.g. `users/admin`. |
| `-e, --env <name>` | The environment. Without it, none is used. An unknown name lists the available ones. |
| `--var NAME=VALUE` | An extra variable, above the environment and collection values. Repeatable. |
| `--secret NAME[=VALUE]` | A secret for the environment (needs `--env`). Without `=VALUE` it is read from the environment variable `NAME`, which keeps it out of the process list. It overrides `.local/secrets/<env>.toml`, which is still read when present. Repeatable. |
| `-d, --data <file>` | A CSV or JSON data file, with the same rules as in the app. |
| `-n, --iterations <n>` | Default: the data file's row count, else 1. |
| `--delay <ms>` | Wait between steps. |
| `--bail` | Stop at the first failed step. |
| `--reporter junit\|json --out <file>` | Write a report. Repeat the pair for several. |
| `--timeout <ms>`, `--insecure`, `--ca-file <pem>` | HTTP settings. The default timeout is 30 s, and the proxy follows `HTTP(S)_PROXY`/`NO_PROXY`. |
| `--verbose` | Print every step's script console output. |

**Same result on every machine.** The run starts from empty runtime values plus `--var`s. `.local/state.toml` is neither read nor written, and the app's settings file isn't read. Values that scripts and captures set still carry from step to step.

**Secrets** are masked by value in the terminal, the console output and both reports, as in the app.

**Exit codes:** `0` everything passed. `1` a step failed, a request file couldn't be loaded (it is reported, not skipped silently), or `pm.setNextRequest` named a request that isn't in the run (in any iteration, unlike the app). `2` bad arguments, or the collection, data file or a report couldn't be read or written. `130` cancelled with Ctrl-C (the reports are still written).

**Reports.** JUnit has one `<testsuite>` per iteration and a `<testcase>` per step, with the folder as the class name. Files that couldn't be loaded are `<error>` test cases. JSON has the totals and every step's URL, status, timing, tests, asserts, script failures and console output, all masked.

GitHub Actions example:

```yaml
- run: cargo build -p zinne-cli --release
- run: target/release/zinne-cli run api-tests --env ci --secret apiKey --reporter junit --out junit.xml
  env:
    apiKey: ${{ secrets.API_KEY }}
```

## Scripts and Postman

**Where scripts run.** A request, a folder and the collection can each have a pre-request and a post-response script (the `[script]` table of the request, folder or collection file, with `pre` and `post` fields). A run goes: pre scripts (collection, then each folder from the outside in, then the request), the request is prepared and sent, post scripts (same order), asserts, captures. Asserts see the variables after the post scripts, and a capture wins over a script write of the same name. A run without scripts creates no script runtime at all.

**Supported `pm.*` subset.** Scripts run in an embedded QuickJS with no file or timer access. The only network access is `pm.sendRequest`. The subset is the list in `zinne_script::SUPPORTED`:
- Tests: `pm.test`, `pm.test.skip`, `pm.expect` (Chai-style assertions).
- Context: `pm.response.*`, `pm.request.*` (editable in the pre phase, read-only after), `pm.info.*`.
- Data rows in a run: `pm.iterationData.*` and the legacy `data` object (see Data files and iterations).
- Variables, each with `get`, `set`, `unset`, `has`, `toObject` and `replaceIn`: `pm.environment` (plus `pm.environment.name`), `pm.collectionVariables`, `pm.globals` and `pm.variables`.
- Legacy globals: `postman.setEnvironmentVariable`, `getEnvironmentVariable`, `clearEnvironmentVariable`, `setGlobalVariable`, `getGlobalVariable`, `clearGlobalVariable`.
- `pm.sendRequest` and the helpers `btoa`, `atob` and `CryptoJS` (see below).

Everything else (`require`, `setTimeout`, `setInterval`, `xml2Json`, `cheerio`, the rest of `CryptoJS`, `pm.cookies`, ...) is not available. The Postman importer lists each such call per request.

**`pm.sendRequest`.** Call it in callback style, with a URL or a Postman request object (`{{var}}` is replaced). A script that fetches a token and keeps it until it expires runs as it is in Postman:

```js
const exp = Number(pm.environment.get("tokenExpiry") || 0);
if (!pm.environment.get("token") || Date.now() >= exp) {
  const basic = btoa(pm.environment.get("clientId") + ":" + pm.environment.get("clientSecret"));
  pm.sendRequest({
    url: pm.environment.get("authUrl"),
    method: "POST",
    header: [{ key: "Authorization", value: "Basic " + basic }],
    body: { mode: "urlencoded", urlencoded: [{ key: "grant_type", value: "client_credentials" }] },
  }, (err, res) => {
    if (err) { console.error(err); return; }
    const j = res.json();
    pm.environment.set("token", j.access_token);
    pm.environment.set("tokenExpiry", String(Date.now() + j.expires_in * 1000));
  });
}
```

A phase can make at most 20 calls. Time spent waiting on the network does not count toward the script timeout (the HTTP timeout and Cancel still stop a call). Calls use the collection's proxy, TLS settings and cookie jar, and are listed in the Timeline under "Script requests" with auth headers masked. A failed call reaches the callback as `err` and the main request is still sent. The Promise form (no callback) is not supported.

**Helpers.** `btoa` and `atob`, and `CryptoJS` with `enc.Utf8`, `enc.Latin1`, `enc.Hex`, `enc.Base64`, `SHA256`, `SHA1`, `MD5`, `HmacSHA256` and `HmacSHA1`.

**Variable scopes.** `get` returns the raw, uninterpolated value, as in Postman. `replaceIn` on `pm.environment`, `pm.collectionVariables` and `pm.globals` interpolates with that scope's own view only; `pm.variables.replaceIn` uses the full priority, dynamic variables included. `pm.environment` writes the active environment's runtime values and `pm.collectionVariables` and `pm.globals` write the collection's runtime values; nothing a script sets is ever written to a committed file. `pm.variables.set` is run-local: the value lives for this run only (pre, request, post) and is never persisted. `unset` removes only the runtime value, so a value from a committed file shows through again.

**Limits.** The script timeout and memory limit are in `~/.config/zinne/settings.toml` (or `$XDG_CONFIG_HOME/zinne/settings.toml`), in the `[scripts]` table (there is no settings UI yet). A value is written only when it differs from the default:

```toml
[scripts]
timeout_ms = 5000   # at least 100
memory_mb = 64      # at least 8
```

QuickJS cannot interrupt a single long native call (a huge `'x'.repeat(n)`, for example). The memory limit bounds that case; the timeout stops everything else, and Cancel stops a running script between statements.

**Console.** The Console panel shows every `console.*` call of a run with its level, phase and origin (collection, folder or request). It keeps at most 5000 entries, 64 KiB per entry and 1 MiB per run. Past a limit, one last warning reads `... n more console messages dropped`. The Console and the test results are masked: every value bound to a name the active environment declares secret (from any layer, including values a script set) is replaced, and so is anything the Timeline already masks. A secret a script derives itself (`btoa(user + ':' + pass)`) is not recognised by value.

**Import Postman Collection.** *Import Postman Collection...* turns a Postman Collection v2.0 or v2.1 file into a new collection: folders, requests, auth (including Digest, AWS Signature, and OAuth 2.0 authorization code and password grants; a callback URL that isn't a loopback address is dropped, so register the default loopback redirect URI with the provider), bodies, variables, scripts, tests and the environments you add in the same dialog. Before anything is written, the dialog lists every value that looks like a secret (marked secret in an environment, or a name containing token, password, secret, apikey, ...) with a **Keep secret** toggle, on by default. A secret you keep goes to `.local/secrets/<env>.toml` (never committed) and its name to the environment's `secrets` list; one you switch off is written as a normal variable. A collection-level secret is added to every environment the import writes. The report lists what was skipped or approximated: unsupported auth types such as OAuth 1.0 and the OAuth2 implicit grant, unsupported script calls such as `require`, `pm.cookies` and CryptoJS members outside the subset, file bodies and file parts (the import copies no files: a relative path is looked up in the new collection's folder when sending, so copy the file there; an absolute path or one outside the collection is cleared), unimplemented dynamic variables, disabled scripts, variable conflicts, and each secret moved. Nothing is fatal. A Postman Collection v1 file or a JSON file that isn't a collection is refused with a message; re-export v1 collections from Postman as v2.1.

**Import Postman Environment.** *Import Postman Environment...* adds an environment or a globals file to the open collection, with the same secrets toggles and report. Globals go into the collection's variables; a name that both define keeps the collection's value and is reported.

**Vendored fixtures.** The Postman importer's tests use files from postmanlabs' postman-collection-transformer, newman and postman-code-generators, vendored unchanged under `crates/zinne-postman/tests/fixtures/postman/` and licensed Apache-2.0. Two files there are hand-written for this project and under its own license, not Apache-2.0: `edge-cases.v2.1.json` and `secrets.postman_environment.json`. The license text, repositories, commits and checksums are in `SOURCE.md` there.

## History

**Per-request History tab.** The **History** tab of the response dock lists the sends of the current request in this session, newest first. It is kept in memory and gone when the app quits. Closing and reopening the request, renaming it or moving it keeps its list. *Clear* (or the palette command *Clear Request History*) wipes the request's sends, in the tab and in the saved history.

**Recent.** The sidebar's **Recent** view (the *Recent* segment at the top of the sidebar) lists every send of every collection, newest first, saved across restarts. Switch to it and back with `cmd-shift-h` (`ctrl-shift-h` on Linux) or *Toggle Recent*; which view is showing is remembered. Opening a row shows the request as sent and the response in read-only tabs. *Open as Draft* turns the request as you wrote it into an unsaved draft in that collection, which can be sent or saved like any other. *Clear Request History* on a focused row wipes that request's sends. *Clear All History…* (palette, or the panel's error state) asks first, then wipes the saved history and every History tab. Deleting a request in the app keeps its rows, shown as "deleted request". The newest 1,000 sends are kept.

**Where it is stored.** One SQLite file, `~/.local/share/zinne/history.sqlite` on every platform, or under `$XDG_DATA_HOME/zinne/` when that is an absolute path. It is never inside a collection, so it is never committed. The file is created on the first send or the first time the panel lists it, not at startup, and recording never delays a send. A failed write is reported once per session and the History tab keeps working. A corrupt file is never deleted silently: the panel shows the error and *Clear All History…*.

**What is masked.** Before anything is written, the value of every variable declared secret in any environment of the collection that is loaded (not only the active one), and the forms the Timeline masks (URL-encoded, JSON-escaped and the like), is replaced in the sent request, the response headers and body, errors, script output, asserts and captures, whether the request references the variable as `{{var}}` or the value was typed in literally or sent back by the server. That includes a secret a script set and a token this run captured into a secret variable. The as-written copy keeps `{{var}}` references; a secret value typed literally in it is masked too.

**Limits.** Masking works by value, so a token that no secret variable holds (not captured, or captured into a normal variable) is saved as received. A response body that is not valid UTF-8 (binary, or text with one invalid byte, for example Latin-1) is saved as received, unmasked. The response body is capped at 1 MB in history; a longer one is saved cut and marked truncated. The request body as sent is capped at 1 MB too, cut without a mark.

## Performance checks

The performance checks are ignored tests. Run them in release:

```sh
cargo test --workspace --release -- --ignored --nocapture
```

The large-spec check (`cargo test --release -p zinne-openapi --test perf_import -- --ignored --nocapture`) imports, loads and self-syncs the GitHub API description and prints its timings. The startup checks run the app with `ZINNE_MEASURE_STARTUP=1`, which prints `history_opened=<bool>` and `startup_ms=<n>` and quits without writing any settings. They need a display (and, on macOS, an unlocked screen for the reopen case), and are skipped with a message otherwise. Set `ZINNE_REQUIRE_DISPLAY=1` to make a missing display fail them instead, as the CI perf job does.

The script checks (`cargo test --release -p zinne-script --test perf_context -- --ignored --nocapture` and `cargo test --release -p zinne-runner --test run -- --ignored --nocapture`) print `phase_us=<n>`, the median cost of one script phase (bound: 10 ms), and `script_overhead_us=<n>`, the extra time of a request with a pre and a post script over the same request without (bound: 25 ms). `overhead_under_5ms` still measures a request with no scripts.

The history checks: `cargo test --release -p zinne-history --test handle -- --ignored --nocapture` prints `insert_ms=<n>`, the median time to write a send with 1 MiB request and response bodies (bound: 50 ms). The startup checks also run with the Recent view remembered open: the history worker must not have started at the measured frame (`history_opened=false`) and no history file may exist after the run (`cold_start_creates_no_history_file`) and must appear shortly after (`history_file_appears_after_the_first_frame`).

## Support

Zinne is free and open source. If it saves you time, you can support its development:

- [Donate with PayPal](https://paypal.me/hieunt308)

Bug reports, fixes and ideas help just as much; see [`CONTRIBUTING.md`](CONTRIBUTING.md).
