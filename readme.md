# RustmanX

RustmanX is the fork of [Rustman](https://github.com/rust-man-org/rustman) that lives beside it: a free and open source API client built in Rust with iced. Native, no webview.

I got tired of API clients that want an account, take hundreds of megabytes, and ship a whole browser to send an HTTP request, so I built my own. Nothing you do in it leaves your machine.

**[RustmanX releases](https://github.com/misswell/rustman/releases/latest)** · **[Upstream Rustman](https://github.com/rust-man-org/rustman)**

## RustmanX beside Rustman

- **Both installs, at once.** RustmanX has its own bundle id (`io.github.misswell.rustmanx`), its own executable (`rustmanx`), its own launcher entry and icon, so `Rustman.app` and `RustmanX.app` (or the Linux and Windows equivalents) never overwrite each other and can run side by side.
- **One workspace.** Both apps use the same data directory (`rustman`, under the platform data dir): the same SQLite database, session and collection git trees. Save a request in either one and the other shows it; the file names inside that directory are the interop contract and stay exactly as Rustman has them.
- **One writer at a time.** Whichever app holds `rustman.lock` writes; the other opens read-only, says so in the status bar, and follows along. That is the same rule Rustman already had — the shared directory just makes it visible.
- **Its own update channel.** RustmanX updates from this fork's newest published release only, including prereleases, never upstream's, and only ever replaces its own app or binary. Point it at another repository of the same shape with `RUSTMANX_UPDATE_REPO=owner/repo`. Its log is `rustmanx.log`, beside the shared database, so the two processes don't interleave.

The sections after this describe the app both projects share.

---

## What's new in 0.4.1

0.4.1 adds collection import from a URL and Bruno, Linux AppImage builds, a Windows setup installer, a reworked undo and fixes for the last data-loss bugs.

- **Import from a URL, and refresh it.** Import an OpenAPI, Postman, single-file Bruno or Rustman collection from a URL, with a header and `{{variables}}` from the active environment. **Refresh** re-fetches it and shows what would change before updating in place ([#67](https://github.com/rust-man-org/rustman/issues/67)).
- **Bruno import.** Import a classic `.bru` project folder, an OpenCollection YAML project, a single-file Bruno JSON export or a standalone `.bru` request. Folders, auth, headers, environments and bodies come across ([#78](https://github.com/rust-man-org/rustman/pull/78)).
- **Better OpenAPI and Swagger import.** Bodies, params, tag folders, servers as environments and security schemes mapped to auth, for OpenAPI 3 and Swagger 2 ([#75](https://github.com/rust-man-org/rustman/issues/75)).
- **Linux AppImage.** Release downloads include `RustmanX-linux-x86_64.AppImage` and `RustmanX-linux-aarch64.AppImage`, with the RustmanX icon and desktop entry inside, plus `.zsync` files and embedded update info for AppImage managers and AppImageUpdate. The in-app updater replaces the AppImage file in place ([#77](https://github.com/rust-man-org/rustman/issues/77), [#79](https://github.com/rust-man-org/rustman/issues/79)).
- **Windows setup installer.** Release downloads include `RustmanX-*-setup-x86_64.exe` and `RustmanX-*-setup-aarch64.exe`, with Start Menu and uninstall entries, next to the zip.
- **Reworked undo, log file, script console and data-loss fixes.** See the release notes for the full list.
- **`rustman-cli run`** ships with every release and runs Bruno project directories too ([#19](https://github.com/rust-man-org/rustman/issues/19)).
- **MCP**, so Codex, Claude Code, Cursor and other agents can inspect, edit, send and test the same workspace over STDIO, local IPC or loopback Streamable HTTP.

## Free, and staying that way

RustmanX is free and open source, and it will stay that way.

- No paid plans or subscriptions.
- No account.
- The app has no telemetry or analytics.
- Your collections, history and environments live on your machine.

The app makes no network call you didn't ask for. The one you can turn on is the update check: **Check on launch** under Settings → About → Updates, off by default. The **Check for updates** button there works any time; once it finds a newer release the same row offers **Download and install**, then **Restart to update**. The bottom-right status bar carries the same flow at all times: **Check for updates**, then **Install update** for a newer release, a download percentage, and **Restart to update**. Everything else happens on demand: your requests, and whatever you sync or download.

## Why Rustman

| | Rustman | Postman | Bruno |
|---|---|---|---|
| Price | Free forever | Freemium / $14mo | Free |
| Install size | ~30 MB | ~350 MB | ~100 MB |
| No account | Yes | No | Yes |
| Zero telemetry | Yes | No | Yes |
| Native GUI (no webview) | Yes | No | No |
| Native HTTP (no CORS) | Yes | No | No |
| WebSocket support | Yes | Yes | No |
| Git for collections | Yes (local + remote) | No | Yes |
| Command palette | Yes | Yes | Yes |
| Pre/post scripts | Yes (own Rust language, not JS) | Yes | Yes |
| Command line runner | Yes (`rustman-cli`) | Yes (Newman) | Yes (Bruno CLI) |
| MCP server | Yes (`rustman-mcp`) | No | No |
| Large response viewer | Yes | No | No |

## Features

### Interface

- **Local API workbench.** Start with POST JSON, GraphQL or WebSocket. Open an HTTP tab to model requests and multiple responses, infer fields, generate examples and JSON Schema, and optionally validate each Send. Local Mock supports ordered conditions, custom headers, status codes and delays without an account. Search Docs by lifecycle stage and reuse Dictionary entries. See the [local walkthrough in Chinese](docs/APIPOST_LOCAL.md).
- **Debug and run.** Apply path parameters, insert pre-request and test snippets, and inspect the request summary, cookies and script console. Run a saved API, folder, collection or case suite from the same workspace. Large text bodies over 512 KiB open with a preview and an option to edit the whole buffer.
- **Local automation.** Right-click a saved request, folder or collection to add it to a scenario. Order and repeat steps, choose an environment, use CSV or JSON rows, add conditions and validate responses without scripts. Extract `$.data.id` as `order_id` and use `{{order_id}}` in the next request. Review failed checks by round and export HTML, JSON or JUnit reports. [Local walkthrough in Chinese](docs/APIPOST_LOCAL.md#在本机串联两个接口).

- **Native GUI.** Built with [iced](https://github.com/iced-rs/iced) and drawn with wgpu. No webview or Electron. Imported Postman JavaScript runs in the bounded local QuickJS helper described under Scripting.
- **Finding requests.** Unnamed tabs and the Save dialog suggest the last URL path segment, falling back to the host. A typed name takes priority. Search collections by name, HTTP method or URL. Clearing the search restores the previous folder expansion.
- **Reading responses.** Maximize the response to hide the request editor temporarily. Formatted JSON masks common credential fields and folds strings longer than 120 characters. Use the display controls to reveal values or expand strings for this response. Tree and Diff keep credentials masked. Raw, Copy body and Save can include original sensitive values. Masking depends on JSON field names and does not cover arbitrary text.
- **The layout.** A thin line above the active request connects it to the editor. Tabs keep their HTTP method colors. Hover over a tab to reveal its close button in the same spot as the unsaved dot. The collection tree shows folder icons and aligns request names by method. When you rename a request, the method and first line stay in place as the name wraps. Below the tabs, the request title, environment, Send and save, and import/cURL menu sit above the method, URL and Send button. Side-by-side panes temporarily stack in narrow workspaces. Drag the divider in the Headers or Params table heading to resize both tables for this window. The response bar shows status, time and size. In formatted JSON, use the **…** menu to expand long strings or show masked values. The eye icon indicates that sensitive values are visible. Loading and error states have a Retry button. The title bar has a search box; **Use system title bar** in Settings → General switches to your desktop's window frame.
- **Command palette.** Ctrl/Cmd+K (or Ctrl/Cmd+P) searches open tabs, saved requests, history and commands, shown in groups.
- **Settings pages.** General (title bar, request timeout, global scripts), Appearance (color mode, theme, density, layout, interface font, font size, zoom), Network & TLS, Git, Shortcuts, and About (version and updates).
- **Themes.** Settings → Appearance offers Violet, Amber, Midnight, Nord, Dracula, Kanagawa, Solarized and Light, plus light and dark palettes inspired by Apipost, Postman and Reqable. Set Light, Dark or System at the top. Each client card groups both variants. Choosing a different family in the current mode keeps System enabled. The original dark themes share Light and remember the last dark selection.
- **Density.** Compact, Standard and Spacious adjust sidebar rows, request tables and pane tabs independently of font size and zoom. Existing workspaces keep Standard until you choose another density.
- **Headers and Params.** Click a value to edit it in place. The text and rows stay aligned. To see a long value on multiple lines, click the **…** beside it.
- **A URL bar that grows.** Clicking into the URL field turns only that field into a wrapped, multi-line textarea, so a long address reads as a whole while you edit it. The method control stays one row high, and the field collapses back to a vertically centered single line when focus leaves. The row above it names the request: click the title to rename it in place, with the saved collection/folder path beside it.
- **New request from the clipboard.** Right-click the **+** button: a copied cURL or HTTPie command opens as its own request in a new tab, and a bare URL becomes that tab's address.
- **Tabs you can reorder.** Drag a tab sideways to preview its new position as neighbouring tabs slide aside. Release to save the order with the session. Closing a tab with unsaved edits offers **Save changes**, **Discard changes** or **Cancel**. Right-click any tab to save all modified tabs or close that tab, others, all, left or right. Force close asks once before discarding unsaved edits.
- **Sessions.** Open tabs, unsaved edits included, are saved in the background 1.5 s after you stop typing and come back on the next launch, with the layout, split, zoom and sidebar. Collections and folders remember their own expanded state, even inside a collapsed parent.
- **Interface language.** Choose English or 简体中文 in Settings → General. RustmanX remembers the choice after restart.
- **Portable Linux build.** No WebKitGTK, GTK or pdfium dependency, so one binary runs on Debian, Arch, NixOS, immutable distros and minimal systems. HTML responses show as readable text.

### Requests and responses

- **HTTP through reqwest.** No browser CORS limits. gzip, deflate, brotli and zstd responses are decoded, and the response keeps its real `Content-Encoding`, `Content-Length` and size on the wire. The response header shows how many redirects were followed.
- **Large responses.** Set the preview limit from 1 to 10 MB in **Settings → General**. The default is 10 MB, and the viewer marks partial previews. Choose **Send and save** beside **Send** to stream the full response to a file in the same request. The response pane shows download progress, and **Cancel** or **Esc** discards the partial download. JSON and XML previews have syntax highlighting, paging and search.
- **Response details and performance.** Alongside the body, the response pane has **Headers**, **Performance**, **Cookies** and **Tests** tabs. Everything they show is read-only selectable text: drag to select or use the copy action in the response toolbar to copy the current page. HTML readable-text and spreadsheet previews are selectable too. The **Performance** tab reports the request id and time, protocol and status, a phase breakdown (prepare, wait for response, download, other) with a bar view, and uploaded/downloaded header and body sizes, including compressed versus decoded bodies. Each response records these measures when sent, and the built-in updater keeps them in saved history snapshots.
- **Network & TLS.** Send HTTP/1.1 only, ignore certificate errors for ordinary requests, or force TLS 1.2 or 1.3.
- **Client certificates (mTLS).** In Settings → Network & TLS, save an HTTPS origin such as `https://api.example.com:8443` with absolute paths to a client certificate chain and an unencrypted private key in PEM format. An optional PEM root CA bundle adds trust for internal servers. Client-certificate connections always verify the server and connect directly. The same local settings apply to GUI, CLI and MCP sends alongside the request's HTTP authentication.
- **Timeout.** Settings → General → Request timeout applies to every request. The default is 30 s.
- **Auth.** Bearer, Basic, Digest, NTLM, API key (header or query), Cookie, and JWT (HS256). The Headers table mirrors preemptive auth headers. Select **Digest** on the Auth tab for servers that challenge with SHA-256 or MD5 and `qop=auth` or no `qop`. Saved and imported Digest requests run through the same transport in the desktop app, CLI, and MCP.
- **Cookie jar.** The Cookies response tab lists the shared jar used by GUI, CLI and MCP sends, with domain, path, Secure/HttpOnly and expiry state. Add or replace cookies from a `Set-Cookie` value, edit or delete individual entries, or clear the jar. Persistent cookies are stored as an AES-256-GCM secure blob in SQLite while the encryption key lives in the operating system credential store, so restart and offline database copies do not expose Cookie values. A CLI run loads that jar and writes back cookies it received when no GUI owns the data directory. While the GUI owns it, new cookies stay live for that CLI run and the CLI says they were not saved. MCP exposes `list_cookies`, `set_cookie`, `delete_cookie` and `clear_cookies`, masks values by default and requires `confirm: true` to delete.
- **OAuth 2.0.** Create a profile in Settings → OAuth 2.0, enter the API's resource origin and the provider's endpoints, then authorize in the system browser or get a token with client credentials. Select the profile on a request's Auth tab. The desktop app, CLI, and MCP reuse the local profile and refresh expired tokens when a refresh grant is available. Client secrets and refresh tokens use the operating system's credential store. Access tokens stay in memory.
- **OAuth 1.0.** Select OAuth 1.0 in the Auth tab and enter an existing consumer key and secret, plus a token and token secret if the API uses them. These fields accept variables. The desktop app, CLI, and MCP sign the initial request with HMAC-SHA1 and follow redirects without the OAuth header.
- **AWS Signature V4.** Select AWS Signature V4, then enter the access key, secret key, optional session token, region and service. Requests are signed over their final buffered URL, headers and body. S3 payload hashes are included. Signed redirects are returned instead of replayed.
- **NTLM.** Select NTLM and enter the username, password and optional Windows domain. Rustman performs the Negotiate and Authenticate handshake over one HTTP/1.1 connection, using `HEAD` probes before sending the user's method and buffered body. `curl --ntlm -u 'DOMAIN\user:password'` imports the same fields. NTLM uses the normal verified TLS path but cannot be combined with insecure-certificate mode, a matching client certificate or multipart uploads. It bypasses proxy and connection-pool settings, and a redirect is returned for inspection instead of replayed. cURL export is unavailable because it would imply curl's separate handshake. Credentials are masked by default exports, Git and MCP.
- **Bodies.** JSON, Text, XML, HTML, GraphQL (query and variables), Raw Binary and forms. JSON and XML have a Format button that pretty-prints the body. XML mixed content stays inline so formatting does not change what the server receives. XML and HTML open in the matching code-editor mode and default to `application/xml` and `text/html`. Forms default to URL encoding and switch to multipart for file uploads. Multiple files stream in 64 KiB chunks with progress and cancellation; local picker paths are scoped to the live tab and never saved. Imported Postman `formdata` requests use multipart even with only text fields. A text body is sent as `text/plain` unless you set a `Content-Type`.
- **Variables.** Expand several environments at once to compare their variables. RustmanX remembers which ones were open across restarts. Expanding an environment leaves the active environment unchanged. Request overrides, Local, Iteration, Environment, Postman Collection and Global scopes resolve recursively in that order through one `VariableContext`. Collection variables stay in Postman collection metadata and are not copied into a generated Environment. Settings → General stores global `key=value` lines; prefix a line with `secret:` to mark it. Common dynamic values such as `{{$guid}}`, `{{$timestamp}}`, `{{$isoTimestamp}}`, `{{$randomInt}}`, `{{$randomUUID}}`, `{{$randomEmail}}`, `{{$randomFirstName}}`, `{{$randomLastName}}`, `{{$randomBoolean}}` and `{{$randomPassword}}` are supported. Missing, cyclic or over-deep active values block the request before it reaches the network. Sensitive values, transitive references and their URL, JSON-escaped or common Base64 forms are masked in the URL preview, script logs, results, response snapshots, history and default MCP output. The URL bar shows the expanded URL.
- **Collection Runner.** Run an entire collection or one nested folder with an optional saved Environment and CSV or JSON iteration rows. Set iterations, request delay, concurrency and stop-on-error. The scheduler spaces request launches, JoinError becomes a failed request, and concurrent tasks never write stale Environment, Collection or Global snapshots over each other. Pause stops new dispatch while in-flight requests finish, Resume continues, and Cancel releases the run. Progress, status, tests, logs and variable issues come from the shared Runner engine used by GUI, CLI and MCP. Finished runs stay in a bounded SQLite history where you can inspect each request, open its linked response, rerun failed requests, clear old runs, or export JSON, HTML and JUnit reports from the same shared run model.
- **Network and streaming.** Each request can override its timeout and turn off redirects in the Network tab. Verified TLS negotiates HTTP/2 with HTTP/1.1 fallback. A `text/event-stream` response opens a live SSE view with parsed Event, Data, ID, Retry, comments, receive times, raw events and the response headers as soon as the stream connects. Each view (Events, Raw, Headers) has a copy action that takes the complete bounded cache rather than its display-truncated preview. SSE network reading is independent from the ordinary response preview. The parser bounds the line buffer and all event field/raw storage before dispatch. Per-stream retention is capped at 8 MiB / 4,096 events, a poll returns at most 4 MiB, and all retained sessions share a 64 MiB budget. Live events use the same sensitive-value masking as the completed response and never present a completed text response as a live stream. MCP can start a pollable SSE session and return parsed or raw events before the response ends. Automatic reconnect is off by default. A bodyless GET can explicitly enable one Last-Event-ID replay, duplicate IDs are suppressed, reconnect can be cancelled, a failed second connection is terminal, and POST is never replayed. Cookies set during a GUI, CLI or MCP request stay in the shared jar. Secure cookies are sent only over HTTPS, including loopback hosts. MCP commits a changed persistent jar once and reports when a read-only workspace cannot save it. Loopback hosts (`localhost`, `*.localhost`, `127.0.0.0/8` and `::1`) always connect directly, bypassing environment and system proxy settings.
- **Long URLs.** Scroll over the address with a mouse wheel or trackpad, or drag a text selection to the field's edge to reveal more of the URL.
- **URL Encoded bodies.** Edit `application/x-www-form-urlencoded` fields in the Body tab. cURL imports with named `--data-urlencode` arguments open as editable rows with their original values.
- **WebSocket.** Type a `ws://` or `wss://` URL and the panel switches to WebSocket mode. Connections use the same TLS settings, proxy and timeout as requests, and events carry bounded previews. The handshake resolves the normal request variables and sends enabled headers, Bearer/Basic/header API-key/JWT auth, and matching native Cookie Jar entries. Text, binary and Ping frames can be sent; incoming Binary/Ping/Pong and close codes are shown. The bounded feed keeps the newest 1,000 messages with Text/Binary/Control filters and preview export. Optional automatic reconnect retries five times with exponential backoff. Digest, NTLM, OAuth and SigV4 are rejected explicitly for WebSockets until their challenge or signing steps are implemented.
- **Code editor.** Syntax highlighting and line numbers for the request body and the response, with full text selection.
- **Scripting.** Pre-request and test scripts can use the native Rustman engine or imported Postman JavaScript. See [Scripting](#scripting).

### Import and export

- **cURL import.** Paste a command into the URL bar, or press Ctrl/Cmd+I to import one from the clipboard. "Copy as cURL" from Chrome, Firefox and Edge works in its bash, Windows cmd and PowerShell forms. Anything that can't be imported, such as a `-d @file` body, `-k`, digest auth or a proxy, is listed in a note rather than dropped. HTTPie commands import the same way.
- **cURL export.** Ctrl/Cmd+E copies the request as a cURL command, with `{{variables}}` filled in, or kept as written with **Keep {{variables}}**.
- **ApiPost.** Choose an exported project JSON file in Import. RustmanX reads folders, HTTP requests and environments locally. It also accepts flat JSON records from v7 collections and v8 recent saves. It does not open ApiPost's live database or contact its cloud. Check warnings for unsupported settings and reattach local files before sending.
- **Preview and undo.** Review folder and request counts before importing a collection file. Skip identical requests in the same collection and folder path, import everything or cancel. Open import history from Import to undo a recorded batch. Editing imported items or adding children locks the batch to protect your changes. Manual replacement and copy after an ID conflict use the separate conflict dialog without batch undo.
- **Postman.** Import v2.0 and v2.1 collections with their folders, standalone environment files, auth (inherited auth too), text and XML bodies, URL-encoded and form-data bodies with file fields, GraphQL and disabled rows. Collection variables remain at Collection scope, and an Environment overrides only the matching names it defines. The compatibility report shows preserved scripts and examples, unsupported behavior, and file fields that need a local attachment. Export a collection as Postman v2.1 or Rustman JSON, which imports back without loss. **Include secrets** in the export dialog is off by default: passwords, tokens, API keys, cookies and credential headers are left out of the file, and `{{variables}}` are always kept. [Postman migration guide](docs/POSTMAN_COMPATIBILITY.md).
- **OpenAPI.** Import an OpenAPI 3 or Swagger 2 spec (JSON or YAML) from the file picker or a URL. Bodies, params, tag folders, servers as environments and security schemes come across; unsupported auth is listed in a warning. `trace`, `query` and `additionalOperations` extension methods import as their own HTTP methods.
- **Bruno.** Import a classic `.bru` project folder, an OpenCollection YAML project, a single-file Bruno JSON export, or a standalone `.bru` request. Folders, collection and folder auth and headers, environments, query and path params, and JSON, XML, GraphQL, form and multipart bodies come across. Bruno's JavaScript scripts and tests are skipped with a warning, since Rustman uses its own scripting engine.
- **From a URL.** Import an OpenAPI spec, Postman collection, single-file Bruno export or Rustman export from a URL, with a header for specs behind auth and `{{variables}}` from the active environment. The collection remembers where it came from: **Refresh** on it fetches it again, shows what would be added, changed and removed, and updates it in place, so open tabs, unsaved edits and the secrets you set stay.
- Import errors and warnings name the item at fault. Importing a collection you already have asks whether to replace it, skip it or import a copy.

### Collections, history and Git

- **Collections.** Folders, drag and drop, and Duplicate from a request's menu. Ctrl/Cmd+S saves a tab to its collection; a new tab asks where, suggesting the title you typed in the row above the URL. Deleting a collection or folder asks first; deleting a request or an environment shows an Undo toast for 8 seconds. If the database can't be written, the status bar says so and the tab stays marked unsaved.
- **Renaming.** Long collection, folder and request names wrap while you edit them. Press Enter or click outside to save, or press Escape to restore the original name.
- **History.** Each entry records the request as it was sent, and opens as a new draft.
- **Git for collections.** The Source Control panel commits collections as JSON files, shows the log and the working diff, restores any commit, makes and switches branches, and handles several repos. Clone, fetch, pull and push go through your system git, so they use the SSH keys and logins you already have.
  - Tokens, passwords, API keys and cookies are stripped from the files Rustman commits and kept in the local database. A pull, branch switch or restore keeps your local values.
  - Commits use the name and email `git commit` would use in that repo, unless you set both in Settings → Git. Rustman never changes your git config.
  - Switching branches with uncommitted changes asks you to commit or discard them first. After a pull, branch switch or restore, tabs without edits update in place, and edited tabs offer **Reload** or **Keep mine**.
  - Opening a folder that isn't a repo asks before running `git init`.

### Keyboard

Ctrl on Linux and Windows, Cmd on macOS. Settings → Shortcuts has the same list.

| Action | Keys |
|---|---|
| Send request | Ctrl/Cmd+Enter |
| New tab, close tab | Ctrl/Cmd+T, Ctrl/Cmd+W |
| Save request | Ctrl/Cmd+S |
| Command palette | Ctrl/Cmd+K |
| Focus the URL | Ctrl/Cmd+L |
| Find in the response (with the response focused) | Ctrl/Cmd+F |
| Copy as cURL | Ctrl/Cmd+E |
| Import cURL from the clipboard | Ctrl/Cmd+I |
| Next or previous tab | Ctrl/Cmd+Tab and Ctrl/Cmd+Shift+Tab, or Ctrl/Cmd+PageDown and PageUp |
| Go to tab 1–9 | Alt+1 to Alt+9 |
| Zoom in, out, reset | Ctrl/Cmd+=, Ctrl/Cmd+-, Ctrl/Cmd+0 |

### Self update

Settings → About → Updates checks only [misswell/rustman](https://github.com/misswell/rustman/releases) and installs a newer release in place: **Check for updates**, then **Download and install** with a progress bar, then **Restart to update**. The bottom-right status bar chip always offers the next step: **Check for updates** when idle, **Install update** with the new version when one is available, download progress while it installs, **Restart to update** when ready, and a click-to-retry state after a failure. The UI names the download source and always verifies the official release's `SHA256SUMS` before extraction. Downloads use the system proxy and standard proxy environment variables. An explicit `RUSTMANX_UPDATE_PROXY` setting can override proxy selection. The updater never probes local ports and has no public mirror fallback. An older version is never installed. Package builds leave the updater out (see [Build from source](#build-from-source)).

On macOS, an update launched from a signed `.app` bundle downloads the release DMG, verifies it against `SHA256SUMS`, checks the staged app's code signature and Gatekeeper assessment against the running app's signing identity, then replaces the whole bundle and relaunches it. That keeps the signature valid and Keychain-backed Cookie encryption keys accessible. A bundle in a read-only location or with a mismatched/ad-hoc signing identity falls back to the manual DMG instructions; a bare executable run outside an app still updates its binary from the tar.gz archive. Versions before this bundle updater need one manual DMG install before in-app updates resume. On Linux, running from an AppImage replaces the AppImage file itself; the other builds swap the binary.

## Scripting

![Rustman Scripting](docs/rustman-scripting.png)

Pre-request and test scripts run on [**rustman-engine**](https://github.com/rust-man-org/rustman-engine), a small native scripting language, or on the sandboxed QuickJS layer used by imported Postman events. The native engine remains the default for locally authored scripts. A test script's assertions land in the response's **Tests** tab, with a selectable **Console** for anything you `print(...)` or `console.log(...)`. **Global scripts** (Settings → General) run before every request's own scripts.

Imported Postman scripts use `pm.environment`, `pm.collectionVariables`, `pm.globals`, `pm.variables`, `pm.iterationData`, `pm.request`, `pm.response`, `pm.info`, `pm.cookies`, the URL-scoped `pm.cookies.jar()` API, `pm.test`, common `pm.expect` assertions and real `pm.sendRequest` Promises. Nested requests use the effective variables at call time, TLS, proxy, the native Cookie Jar, the request network timeout and shared cancellation without recursively running user scripts. They never inherit the parent request or Collection authentication; add an explicit `Authorization` header when a nested call needs credentials. Cookie values and script-set Cookies are masked from logs. Collection, folder and request pre-request events run in Postman order, and test events run in reverse folder order. Runner sends expose the real one-based `pm.info.iteration`; manual sends use 0. QuickJS runs in a disposable helper process behind a versioned, size-limited IPC protocol. The parent keeps network, Cookie, credential and store access, terminates the helper on timeout or cancellation, and never replays a script after a helper crash. CPU and network deadlines remain separate, with heap, stack, source and console limits. [Compatibility limits](docs/POSTMAN_COMPATIBILITY.md).

A pre-request script's `set_env` applies to the request it runs for, so a `{{token}}` it sets is the one that is sent. In a test script, `body()` returns the body that was sent, including `set_body` changes.

You get `env`/`set_env`, `header`/`headers`/`set_header`, `cookie`, `body`/`set_body`, `url`, `test`, `print`, `contains`, base64, `jwt_decode`, `json_parse`/`json_stringify`, and AES-256-GCM. `==` compares lists and objects by content. `contains` covers keyword checks:

```
test("no stack trace leaked", !contains(response.text(), "panicked at"))
test("user is an admin", contains(response.json().roles, "admin"))
```

It is a substring test on a string, a membership test on a list and a key test on an object. `haystack.contains(needle)` is the same function.

Full grammar, built-ins, limits, and a copy-pasteable **LLM prompt** that writes scripts for you: [rust-man-org.github.io/rustman/scripting.html](https://rust-man-org.github.io/rustman/scripting.html).

## Command line

`rustman-cli run` sends every request in a collection, in the order the app lists them, and prints one line per request. It is meant for scripts and CI.

Each release ships it next to the app downloads as `rustman-cli-<arch>-linux.tar.gz`, `rustman-cli-universal-macos.tar.gz` and `rustman-cli-<arch>-windows.zip`. To build it yourself:

```sh
cargo build --release -p rustman-cli
target/release/rustman-cli run api.postman_collection.json --var base_url=https://staging.example.com
```

```
200       12 ms     1.5 KB  GET List items
                             failed: has id

1 request, 1 failed
```

- `SOURCE` is a collection file (Rustman, Postman, OpenAPI, HTTPie or Bruno), a Bruno project directory, or the name or id of a collection saved in the app.
- `--env <NAME>` fills in `{{variables}}` from a saved environment, and `--var KEY=VALUE` sets one on top; repeat it as needed.
- `--request <NAME>` sends only the requests with that name or id.
- Pre-request and test scripts run, plus the app's global scripts for a saved collection. What one request's scripts set, the next one reads. `--no-scripts` turns them off.
- `--timeout <MS>` defaults to 30000. `--iterations`, `--data <CSV|JSON>`, `--delay <MS>`, `--concurrency`, `--stop-on-error`, `--insecure` and `--data-dir <DIR>` control runs.
- `--report json|html|junit --output <PATH>` writes a file report with iteration, status, timing, assertions, script errors and logs. `--json` prints the result stream. `rustman-cli --help` lists all options.
- A request fails when no response came back, its status is 400 or more, or a test failed. The exit status is 0 when nothing failed, 1 when a request failed, and 2 when nothing could be run.

Each release ships the CLI and MCP server as separate archives beside the app. The CLI also reads Bruno project directories.

## MCP

`rustman-mcp` exposes the running Rustman workspace to MCP hosts. It is not a second API client: tools call the same Rust service used by the GUI and CLI, and the GUI stays the owner of the data directory.

- **Transports.** STDIO is the default. `--http` serves Streamable HTTP at `/mcp` on loopback only; non-loopback binds are refused.
- **Shared data.** When Rustman is open, the MCP server connects to its local Unix socket or Windows named pipe. The GUI keeps the data-directory lock and refreshes itself after agent writes. When Rustman is closed, `--headless` opens SQLite through the same single-writer lock; it never starts a second writer.
- **Surface.** 72 tools cover requests, collections and folders, environments, cookies, scripts, runs, pollable SSE, history, cURL/Postman/OpenAPI import and export, response comparison, schema checks, benchmarks and bounded load tests. Resources expose collections, requests, environments, recent history and run reports, with prompts for common debugging and testing workflows.
- **Permissions.** Settings → MCP offers Read only, Read write and Full access. Secrets are masked by default and are only revealed in Full access with `include_secrets: true`. Every delete requires `confirm: true`, including in Full access.
- **Safety.** Cloud metadata addresses are blocked before sends and on redirects. Response previews, batch runs, load tests and timeouts have hard caps. STDIO logs go to stderr, never stdout.

Print a ready-to-paste client entry:

```sh
rustman-mcp --require-gui --print-config
```

Settings → MCP can copy the desktop configuration, start a loopback HTTP child, switch the tool permission mode, and show connection status and recent calls. Use the copied configuration while RustmanX is open. After restarting the app, reconnect from your MCP client. The protocol and architecture details are in [docs/MCP.md](docs/MCP.md).

## What works and what does not

A few things are still missing.

- **Concurrent script mutation is intentionally isolated.** Serial runs persist Postman Environment, Collection and Global writes in order. Runs with concurrency greater than 1 keep those writes inside each task so stale snapshots cannot overwrite another task.
- **Git commits are manual.** Nothing commits on save. Merge conflicts aren't resolved in the app: resolve them with git, and Rustman reads the result back.
- **Query params are not treated as secrets.** Git commits and exports blank auth fields, cookies and credential headers, but a key typed into a query param stays in the file.
- **Postman JavaScript is a compatibility subset.** The native engine remains the default. QuickJS covers the APIs and common Chai assertions listed above. Plugin/extended Chai compatibility and Unix rlimit / Windows Job Object resource profiles remain open.
- **The CLI doesn't save what scripts change.** `set_env` in a `rustman-cli` run lasts for that run only.

## Download

Grab the latest build from the [RustmanX releases page](https://github.com/misswell/rustman/releases/latest).

| Platform | File |
|---|---|
| macOS (Apple Silicon + Intel) | `RustmanX-macos-universal.dmg` |
| Windows x86_64 | `RustmanX-*-setup-x86_64.exe` or `RustmanX-windows-x86_64.zip` |
| Windows arm64 | `RustmanX-*-setup-aarch64.exe` or `RustmanX-windows-aarch64.zip` |
| Linux x86_64 | `RustmanX-linux-x86_64.AppImage` or `RustmanX-linux-x86_64.tar.gz` |
| Linux arm64 | `RustmanX-linux-aarch64.AppImage` or `RustmanX-linux-aarch64.tar.gz` |
| CLI (Linux) | `rustman-cli-<arch>-linux.tar.gz` |
| CLI (macOS) | `rustman-cli-universal-macos.tar.gz` |
| CLI (Windows) | `rustman-cli-<arch>-windows.zip` |
| MCP server (Linux/macOS/Windows) | `rustman-mcp-<arch>-<os>` archives |

From 0.4.0 on, each release also has a `SHA256SUMS` file for checking the downloads.

The Windows setup.exe installs `RustmanX.exe` with Start Menu and uninstall entries (`packaging/windows/rustman.iss`). The zip is still what the in-app updater downloads. The Linux AppImage holds the binary, icon, desktop entry, `libz`, `X-AppImage-*` metadata and AppImageUpdate info, and ships with a matching `.zsync` file; make it executable and run it (it needs FUSE 2, or `--appimage-extract-and-run` where FUSE is unavailable). The tarball holds the binary, its icon and desktop entry, and `install-desktop-entry.sh`, which installs the last two for your user so the app shows its own icon. The binary has no WebKitGTK, GTK or PDF runtime dependency. HTML responses show as readable text, and PDFs as a binary-response summary.

### Debian

Rustman is available from the [pkg.haus](https://pkg.haus) APT archive for Debian stable, testing and unstable on amd64 and arm64, built from source at release tags. Set up the archive per the instructions on [pkg.haus](https://pkg.haus), then run:

```sh
sudo apt install rustman
```

## Build from source

You need:

- [Rust](https://www.rust-lang.org/tools/install) 1.88 or newer. Rustman uses edition 2024 and let chains, and some dependencies need 1.88. The latest stable Rust works.
- A C compiler and CMake. git2 builds vendored libgit2 and OpenSSL, and rusqlite bundles SQLite, all from source.
- On Linux, the system libraries listed below.

The scripting engine and the editor fork come from `rust-man-org` repos on GitHub. Cargo fetches them, so there is nothing extra to clone.

```sh
git clone https://github.com/rust-man-org/rustman
cd rustman
cargo build --release
```

The app ends up at `target/release/rustman`. `cargo build --release -p rustman-cli` builds the command line runner at `target/release/rustman-cli`. The longer guide is [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

Package managers should build with `--no-default-features`:

```sh
cargo build --release --no-default-features
```

That compiles the in-app updater out: no launch check, no Updates card in Settings → About, no update banner, and none of the code that replaces the running executable or app bundle. The package manager stays the only thing that changes the installed executable. The default build keeps the updater.

### Linux system dependencies

```sh
sudo apt-get install -y \
  libxkbcommon-dev libxkbcommon-x11-dev libxi-dev libx11-dev \
  libxcb1-dev libxcb-xkb-dev libdbus-1-dev \
  pkg-config cmake build-essential
```

macOS needs the Xcode command line tools and Windows the MSVC build tools, plus CMake on both.

On Windows, after a release build, [Inno Setup 6](https://jrsoftware.org/isinfo.php) can turn `target/release/rustman.exe` into an installer:

```bat
ISCC.exe packaging\windows\rustman.iss
```

The setup lands in `dist/`. Pass `/DMyAppVersion=…` and `/DMyArch=…` to override the defaults in the script.

On Linux, after a release build, `packaging/linux/build-appimage.sh` builds `Rustman-linux-<arch>.AppImage` and its `.zsync` file for the host x86_64 or aarch64 (or set `ARCH`, and `VERSION` to override the version from `Cargo.toml`) with pinned, checksum-verified AppImage tools.

### Development

```sh
cargo run
cargo test --workspace
```

## Tech stack

- **GUI.** [iced](https://github.com/iced-rs/iced) 0.14, drawn with wgpu.
- **HTTP.** reqwest with rustls.
- **WebSocket.** tokio-tungstenite.
- **Storage.** rusqlite with bundled SQLite, the source of truth for your data.
- **Collection version control.** git2 (vendored libgit2 and OpenSSL) for local commits, and your system git for remotes.
- **Code editor and highlighting.** Rustman's [iced-code-editor-rustman](https://github.com/rust-man-org/iced-code-editor-rustman) fork (upstream by LuDog71), pinned to a tag and backed by syntect.
- **Self update.** self-replace.
- **Scripting.** [rustman-engine](https://github.com/rust-man-org/rustman-engine) for native scripts, and pinned `rquickjs`/QuickJS for the Postman compatibility layer.
- **MCP.** The official [rmcp](https://crates.io/crates/rmcp) Rust SDK, pinned to `3.12.1`, with local IPC over Unix sockets or Windows named pipes.

## Documentation

- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md): building, the workspace crates, the app's architecture, persistence and testing.
- [docs/MCP.md](docs/MCP.md): MCP tools, resources, prompts, process model, permissions and security boundaries.
- [rust-man-org.github.io/rustman/scripting.html](https://rust-man-org.github.io/rustman/scripting.html): the scripting reference, with worked examples and an LLM prompt you can copy.
- [rust-man-org.github.io/rustman/#roadmap](https://rust-man-org.github.io/rustman/#roadmap): what I am building next.

## Thanks

Two things Rustman relies on live in their own repos under [rust-man-org](https://github.com/rust-man-org), pinned by tag and fetched by cargo.

- **[iced-code-editor](https://github.com/LuDog71FR/iced-code-editor)** by **LuDog71** is the editor behind the request body and the response viewer. Rustman uses its own MIT-licensed fork, [iced-code-editor-rustman](https://github.com/rust-man-org/iced-code-editor-rustman), so it can be patched without waiting on a release. Thank you for building it.
- **[rustman-engine](https://github.com/rust-man-org/rustman-engine)** is the scripting language, written for Rustman.

Rustman also stands on [iced](https://github.com/iced-rs/iced), [reqwest](https://github.com/seanmonstar/reqwest), [tokio](https://github.com/tokio-rs/tokio), [syntect](https://github.com/trishume/syntect), [rusqlite](https://github.com/rusqlite/rusqlite) and [git2-rs](https://github.com/rust-lang/git2-rs).

## AI and contributions

Rustman is built with help from AI coding tools, and pull requests made with AI are welcome. Every PR, AI-assisted or not, is held to the same bar: idiomatic Rust, SOLID design, clean code with few comments (only where the reason isn't obvious), no dead code, and a test for every fix.

New features go through an issue first: open one and agree on the design, then send the PR. Bug fixes can go straight to a PR.

## Come say hi

Questions, bugs and ideas are welcome on the **[Discord](https://discord.gg/vfa8rKYzKG)**.

## License

MIT. See [LICENSE](LICENSE).
