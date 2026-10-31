# Zinne vs Postman vs Bruno

Feature comparison as of 2026-10-31 (Zinne v0.2.1). The Zinne column comes from the code and README; the Postman and Bruno columns are from general knowledge and were not re-checked against their current releases, so verify any row you rely on.

Legend: ✅ supported · ⚠️ partial · ❌ not supported

## Core and philosophy

| Feature | Zinne | Postman | Bruno |
|---|---|---|---|
| App technology | Native Rust/GPUI | Electron | Electron |
| Startup and large-response speed | ✅ Main design goal (virtualised body view, formatting off the UI thread) | ⚠️ Heavy | ⚠️ Lighter than Postman |
| Works offline, no account | ✅ | ⚠️ Lightweight/offline mode is limited; most features need an account | ✅ |
| No telemetry or cloud | ✅ Never phones home | ❌ Cloud first | ✅ |
| Storage format | Plain TOML files, git-friendly | Cloud workspace (JSON export) | `.bru` / YAML files, git-friendly |
| Reloads when files change on disk | ✅ Checks every 1s | ❌ | ✅ |
| Price and licence | Free, MIT/Apache-2.0 | Freemium, team features paid | Open-source core, paid Golden Edition |
| Platforms | macOS (arm64 build), Linux | Win/macOS/Linux/Web | Win/macOS/Linux |

## Protocols and requests

| Feature | Zinne | Postman | Bruno |
|---|---|---|---|
| HTTP/REST (all methods and custom ones) | ✅ | ✅ | ✅ |
| Path params (`:id`) | ✅ | ✅ | ✅ |
| GraphQL | ❌ | ✅ | ✅ |
| WebSocket / Socket.IO | ❌ | ✅ | ⚠️ WebSocket in newer versions |
| gRPC | ❌ | ✅ | ✅ |
| MQTT / SSE / SOAP-specific | ❌ | ✅ | ⚠️ |
| Bodies: JSON, text, XML, form-urlencoded, multipart, file | ✅ | ✅ | ✅ |

## Auth and network

| Feature | Zinne | Postman | Bruno |
|---|---|---|---|
| Bearer, Basic, API key (header or query) | ✅ | ✅ | ✅ |
| Auth inherited from folder or collection | ✅ | ✅ | ✅ |
| OAuth 2.0 | ❌ (the Postman import reports it as skipped) | ✅ | ✅ |
| Digest, AWS SigV4, NTLM, Hawk, etc. | ❌ | ✅ | ⚠️ Digest, AWS SigV4, NTLM, WSSE |
| Cookie jar | ⚠️ View and clear only | ✅ Full editor | ✅ |
| Proxy (system, manual, off) | ✅ (system mode reads env vars only) | ✅ | ✅ |
| Custom CA, client certificate, skip TLS verify | ✅ | ✅ | ✅ |
| Timeout and redirects per request | ✅ | ✅ | ✅ |

## Variables, environments, secrets

| Feature | Zinne | Postman | Bruno |
|---|---|---|---|
| Environments and collection variables | ✅ | ✅ (plus globals) | ✅ |
| Secrets kept out of git | ✅ `.local/secrets/`, never committed | ⚠️ Vault, cloud-synced | ✅ `.env` and secret providers |
| Secrets masked in history, console and timeline | ✅ Masked by value, including encoded forms | ⚠️ | ⚠️ |
| Uses the OS keychain | ❌ On purpose | ✅ | ⚠️ |

## Scripting and testing

| Feature | Zinne | Postman | Bruno |
|---|---|---|---|
| Pre- and post-request scripts | ✅ Collection, folder and request level | ✅ | ✅ |
| Script API | ⚠️ A subset of `pm.*` (test, expect, variables, request, response, `setNextRequest` in runs), sandboxed in QuickJS | ✅ Full `pm.*` | ✅ `bru`/`req`/`res`, with `pm` translated on import |
| `pm.sendRequest`, `require` / npm, timers, CryptoJS | ❌ | ✅ | ✅ |
| Asserts without code | ✅ eq, neq, gt, lt, contains, matches, exists, isType | ❌ Scripts only | ✅ |
| Save a response value into a variable | ✅ Captures | ⚠️ Via scripts | ⚠️ Via scripts or vars |
| Console panel | ✅ Masked, filterable | ✅ | ✅ |
| Collection or folder runner | ✅ In order, variables carried between requests, `pm.setNextRequest`, live results (no data files or CLI yet) | ✅ | ✅ |
| Data-driven runs (CSV/JSON) | ❌ | ✅ | ✅ |
| CLI for CI | ❌ | ✅ Newman / Postman CLI | ✅ `bru` CLI |

## Import, export, interop

| Feature | Zinne | Postman | Bruno |
|---|---|---|---|
| Paste cURL / copy as cURL | ✅ (rewrites the URL to `{{baseUrl}}`, warns before copying secrets) | ✅ | ✅ |
| Code generation for other languages | ❌ cURL only | ✅ Many languages | ✅ |
| Import OpenAPI 3.0/3.1 | ✅ (Swagger 2.0 is refused) | ✅ | ✅ |
| Re-sync from an updated OpenAPI spec | ✅ Three-way merge, preview, conflict resolution | ⚠️ Spec ↔ collection sync | ❌ |
| Import Postman collections and environments | ✅ v2.0/2.1, with a secrets review | n/a | ✅ |
| Import Insomnia | ❌ | ✅ | ✅ |

## Response, history, UI

| Feature | Zinne | Postman | Bruno |
|---|---|---|---|
| Highlighted body with search, copy, save | ✅ | ✅ | ✅ |
| Timeline (redirect hops, request as sent) | ✅ | ⚠️ Console | ✅ |
| Image, HTML or PDF preview | ❌ | ✅ | ✅ |
| JSON filter / JSONPath in the response | ❌ | ⚠️ | ✅ |
| History | ✅ Per request and global, saved in SQLite, masked | ✅ Cloud | ⚠️ Limited |
| Command palette and fuzzy request finder | ✅ | ⚠️ | ⚠️ |
| Keyboard-first, themes | ✅ | ⚠️ | ⚠️ |

## Platform and team features (Postman's main extras)

| Feature | Zinne | Postman | Bruno |
|---|---|---|---|
| Collaboration | Through git | Cloud workspaces, comments, roles | Through git (with paid extras) |
| Mock servers | ❌ | ✅ | ❌ |
| Monitors / scheduled runs | ❌ | ✅ | ❌ |
| API docs publishing | ❌ | ✅ | ⚠️ Per-request docs |
| API design, Flows, AI assistant | ❌ | ✅ | ⚠️ |

## Where things stand

- **Where Zinne is ahead:** native speed, strong secret handling (masking everywhere, `.local/` kept out of git, no keychain), the OpenAPI three-way sync, asserts and captures you set up without code, and a Postman import that reviews secrets.
- **Main gaps compared with Bruno:** no CLI or data-driven runs, no GraphQL, WebSocket or gRPC, no OAuth2 or Digest auth, a limited script API, no code generation, and no response preview.
- **Compared with Postman,** the gap is mostly its cloud platform (mocks, monitors, docs, team workspaces). Zinne leaves that out on purpose.

## Top 5 features to add

Should add: how much the feature matters for Zinne's audience (developers testing their own APIs and sharing collections through git), out of 5. Difficulty: estimated effort given the current crates.

| # | Feature | Should add | Difficulty | Why |
|---|---|---|---|---|
| 1 | **Collection / folder runner** (run in order, pass/fail summary, captures carried from one request to the next, optional CSV/JSON data file) | ★★★★★ | Medium | The biggest gap compared with both tools. Asserts, captures and scripts are only fully useful when requests can be chained. `zinne-runner` already runs one request with no UI, so most of the work is ordering, sharing variables across a run, and a results view. |
| 2 | **Headless CLI** (`zinne run <collection> --env dev`, JUnit/JSON report, non-zero exit on failure) | ★★★★★ | Low–Medium (once #1 exists) | Collections that live in git should run in CI. This is what Newman and `bru` are used for. It reuses the runner from #1, plus argument parsing, report output and secret loading from env vars or `.local/`. |
| 3 | **OAuth 2.0** (client credentials, password, authorization code with PKCE, token refresh, token stored as a secret) | ★★★★☆ | High | Many real backends need it, and the Postman importer already reports it as skipped. Client credentials is straightforward. Authorization code needs a browser hand-off and a loopback callback, token caching and refresh, and it has to work with secret masking. Start with client credentials. |
| 4 | **`pm.sendRequest` in scripts** (plus a small crypto/encoding helper set) | ★★★★☆ | Medium | Fetching a token in a pre-request script is one of the most common Postman patterns. Without it, many imported collections break, and the importer has to flag every call. The work is an async bridge from QuickJS to `zinne-http` that respects the timeout, Cancel and masking. |
| 5 | **GraphQL requests** (body type with query + variables, schema introspection, autocomplete) | ★★★☆☆ | Medium (basic) / High (with autocomplete) | Both competitors support it, and it is the most common protocol after REST. A query + variables editor sent as JSON is small. Introspection-driven completion and docs are where the effort goes. |

**Close runners-up:** code generation beyond cURL (★★★☆☆, Low), response preview for images and HTML plus a JSON filter (★★★☆☆, Low–Medium), Digest / AWS SigV4 auth (★★☆☆☆, Medium), and WebSocket (★★☆☆☆, Medium–High).
