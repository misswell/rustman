# RustmanX development notes

This is the doc I keep for myself about how RustmanX (the fork of Rustman) is built, what is solid, and what is still rough. Rustman is an [iced](https://iced.rs) API client in a Cargo workspace: the app in `src/` (about 38k lines) and library crates in `crates/` (about 29k), tests included, plus [rustman-engine](https://github.com/rust-man-org/rustman-engine) for scripting. The app's entry point is `src/main.rs`, which calls `app::run` in `src/app/mod.rs`.

Where something is stubbed or half wired, I say so.

## RustmanX's own identity

`src/brand.rs` holds every fact that makes this build RustmanX rather than Rustman, and the values two projects must not share:

| Constant | Value | Why |
|---|---|---|
| `NAME` | `RustmanX` | Window title, title bar, About, prose. |
| `ID` | `io.github.misswell.rustmanx` | Bundle id, Linux `.desktop` basename and Wayland app id. Rustman's is `io.github.animeshchaudhri.rustman`; a shared id would put both apps in one Launch Services slot, one dock icon group and one window class. |
| `DATA_DIR` | `rustman` | **Shared with Rustman on purpose.** Same SQLite database, same session blob, same collection git trees — that is the interop. The file names inside it (`rustman.db`, `rustman.lock`, `collections/`) are the contract and never change. |
| `LOG_FILE` | `rustmanx.log` | Beside the shared database, so two processes don't interleave one log. |
| `UPDATE_REPO` | `misswell/rustman` | This fork's release channel. Rustman's updater reads `rust-man-org/rustman`; neither may offer the other's archives. |

The packaged executable is `rustmanx` (`RustmanX.exe` on Windows), while Cargo still builds the target as `rustman`: `release.yml` renames it as it packs. That name is what a self-update swaps (`rustman-update`'s `archive::BIN_NAME`) and what the desktop entry, the installer and the Windows install folder key on. The MCP server and the CLI keep their `rustman-*` names and speak the same protocol over the same directory, so either channel's copy serves either app.

Two apps on one workspace means one writer: the first to take `rustman.lock` writes, the other opens read-only and says so (`rustman-store`'s `ReadOnly::InUse`). The banner wording names both apps on purpose. Schema changes belong in `rustman-store` and must stay readable by Rustman; a newer-only schema would lock the original out of its own data.

The update channel lives in `crates/rustman-update/src/release.rs`: `DEFAULT_REPO`, an `RUSTMANX_UPDATE_REPO=owner/repo` override for staging, an `RUSTMANX_GITHUB_TOKEN` for a private mirror, and asset names that must match `release.yml` (`RustmanX-linux-<arch>.tar.gz`, `RustmanX-windows-<arch>.zip`, `RustmanX-macos-universal.tar.gz`/`.dmg`, plus `SHA256SUMS`). It reads the repository's published releases and selects the newest tag, including beta and RC prereleases while ignoring drafts. Version order is core first, then the build: `0.5.2-beta.1` < `0.5.2-beta.2` < `0.5.2-rc.1` < `0.5.2` < `0.5.2-fork.<day>` < `0.5.2-fork.<day>.N`, so later betas, stable releases, and date-stamped fork releases replace their predecessors. Update traffic goes through the system proxy (reqwest's `system-proxy` feature), the shell's proxy variables, or a local proxy found by `crates/rustman-update/src/proxy.rs`; downloads that stay slow or stall move to the mirrors in `MIRRORS`, but only after `SHA256SUMS` has been fetched from GitHub itself. A route whose bytes fail that checksum is discarded and the next route is tried. Inside a signed macOS `.app` bundle the updater installs the DMG and replaces the whole bundle; a bare macOS executable still updates from the tarball.

## Toolchain

You need Rust 1.88 or newer: the code is edition 2024 and uses let chains, and several dependencies (wgpu, image, zip, time) need 1.88. The latest stable Rust works. Two dependencies come from `rust-man-org` repos on GitHub (the engine and the editor fork) and cargo fetches them. You also need a C compiler and CMake, because git2 builds vendored libgit2 and OpenSSL and rusqlite bundles SQLite, all from source. On Linux add the X, xkb and dbus dev packages: `libxkbcommon-dev libxkbcommon-x11-dev libxi-dev libx11-dev libxcb1-dev libxcb-xkb-dev libdbus-1-dev pkg-config cmake build-essential`.

- `cargo build --release` builds the app at `target/release/rustman`. A plain `cargo build` in the root builds only the app package.
- `cargo build --release -p rustman-cli` builds the command line runner at `target/release/rustman-cli`.
- `cargo build --release -p rustman-mcp` builds the MCP server at `target/release/rustman-mcp`.
- `packaging/linux/build-appimage.sh` builds `RustmanX-linux-<arch>.AppImage` and its `.zsync` from the release binary with pinned, SHA-256-checked appimagetool 1.9.1 and type2-runtime 20251108. It ships the RustmanX desktop entry (without `TryExec`, plus `X-AppImage-*` metadata), icon and `libz`, stamps metadata from the version in `Cargo.toml` (or `VERSION`) and embeds `gh-releases-zsync` update info for `misswell/rustman`.
- `cargo run` for day to day work.

For distro packaging, build with `--no-default-features`. That compiles out the in-app updater (the launch check, the Updates card in Settings → About, the update banner, and the binary-swapping code), so the package manager is the only thing that delivers updates.

## Workspace layout

The root package is the `rustman` app (iced). Everything below the UI lives in library crates under `crates/`, and none of them depends on iced. Dependencies point one way. `rustman-core` and `rustman-update` depend on no other Rustman crate; most libraries depend on core, `rustman-service` combines the domain, transport, scripting, storage and format crates, and the GUI, CLI and MCP server sit on top. Each crate in the table depends only on crates above it.

| Crate | What it owns | Depends on |
|-------|--------------|------------|
| `rustman-core` | The domain model, pure helpers and ports, no I/O. `domain::{collection, group, request, model, resolved, headers, ids, response, environment, history}`: `model::Request` keeps every auth scheme's and body kind's settings, and `effective()` is what is sent; `resolved::ResolvedRequest` is a request with its variables expanded, the one input to transports and exporters. `run` (`Runner`, the `HttpTransport` and `Clock` ports, `Response`, `SendOptions`), `script` (the `ScriptHost` port; `prepare` runs the pre-request scripts and `run_tests` the test scripts), `store` (`Workspace`, `Change`, and the `WorkspaceStore`/`HistoryStore`/`SessionStore` ports), `secrets` (which saved values are credentials, and `strip_secrets`), `template` (`substitute`, `resolve_url`), `text`, `url`, `time`, `jwt`. | serde, serde_json, uuid, base64, hmac, sha2 |
| `rustman-formats` | Import and export. `curl` (shell → options → parser, and `export` from a `ResolvedRequest`), `import` (`FormatRegistry` ranking ApiPost, HTTPie, Postman, OpenAPI/Swagger, Bruno and the native format by how sure each is; `import_collection` returns the collections with their warnings; `classify_pasted_command`; `ExportOptions` with `include_secrets`), and `html` (readable text from HTML responses). Fixtures live in `crates/rustman-formats/tests/fixtures/`. | core, serde_json, serde_yaml |
| `rustman-http` | The transport. `ReqwestTransport` implements `HttpTransport`; it decodes gzip, deflate, br and zstd itself, so the size cap applies to the decoded body and the response keeps its wire headers and wire size. `TlsOptions` with `TlsPin`, `build_client_with`, `make_jwt`, and `websocket` (a reqwest HTTP/1.1 upgrade handed to tokio-tungstenite, so the TLS settings, environment proxies and timeout apply; events carry bounded previews). | core, reqwest, async-compression, tokio |
| `rustman-script` | `Engine`, the native Rustman `ScriptHost`, over `rustman-engine`. The app and the CLI share it. | core, rustman-engine |
| `rustman-postman-js` | Sandboxed Postman JavaScript. A bounded, on-demand QuickJS worker exposes only the explicit `pm` API. `pm.sendRequest` returns a Promise through a typed host callback and carries live variables, while JavaScript CPU time is tracked separately from network waits. Cookie changes are reported to the caller and hostile fixtures cover cancellation, stack, heap, source, Promise and console limits. This is thread isolation, not process isolation. | serde, rquickjs, tokio |
| `rustman-store` | SQLite persistence (rusqlite). `SqliteStore` implements the core storage ports, and `StoreThread` runs one on its own thread, jobs in order. Also free functions over a `Connection`: collections, groups, requests, environments, history (with `history_summaries` that never read requests, and bodies over 10 MiB left out), the bounded Run Ledger, and the session blob. Numbered migrations tracked in `PRAGMA user_version`; multi-statement writes run in a savepoint. `data_dir` holds the lock that lets one process write a data directory. | core, rusqlite, tokio (sync) |
| `rustman-git` | `vcs` (the git working tree with one JSON file per collection, via git2 and your system git: history, branches, remotes, identity, and keeping local secrets on read-back) and `repos` (the `git_repos.json` registry). Writes are atomic. | core, git2 |
| `rustman-update` | The in-app self-update: `check` and `install` against the GitHub releases, verified against the release's `SHA256SUMS`, proxy detection and checksum-guarded mirror fallback, whole-bundle replacement from the DMG inside signed macOS apps, AppImage in-place replacement, and `restart`. The app depends on it only with the `self-update` feature. | reqwest, self-replace, sha2, flate2/tar (zip on Windows) |
| `rustman-service` | The shared application service. It owns workspace CRUD, the send pipeline, native and Postman scripts, environment updates, HTTP, tests, history, bounded asynchronous runs with pause/resume/cancel, pollable SSE sessions, imports and exports, diagnostics, permissions, redaction and the RPC dispatcher used by MCP and IPC. | core, formats, http, script, postman-js, store |
| `rustman-ipc` | The local MCP transport: Unix sockets and Windows named pipes, length-prefixed JSON frames, protocol/token handshake, private endpoint permissions, authenticated client-presence callbacks and the client used by `rustman-mcp`. It owns transport only; every method goes through `rustman-service`. | tokio, serde |
| `rustman-mcp` | The `rustman-mcp` binary: 72 rmcp tools, resources, prompts, STDIO, authenticated loopback Streamable HTTP, and backend selection between the GUI's IPC endpoint and a headless service. Pollable SSE tools share the service parser and redaction path. | service, ipc, rmcp, tokio, serde |
| `rustman-cli` | The `rustman-cli` binary. It calls the shared Runner with Iterations, CSV/JSON data, Delay, Concurrency, Stop-on-error and JSON/HTML/JUnit reports, and `run <SOURCE>` reads a Rustman, Postman, OpenAPI, HTTPie or Bruno file, a Bruno project directory, or the app's saved data, with `--env`/`--var`, a table or `--json`, and exit status 1 when a request fails. It does not maintain a separate execution loop. | service, core, formats, store |
| `rustman-testkit` | Dev-only: deterministic fixture builders, JSON comparison, and self-cleaning temp dirs, shared by every crate's tests and by the app's golden tests. | core |

The app depends on core, formats, git, http, script, service and store, on IPC for its local MCP endpoint, and on update behind `self-update`.

Each library crate uses a typed `thiserror` error. At the boundary the ports report `TransportError`, `ScriptError` and `StoreError`, and the older free functions `Result<_, String>`; all carry text worded for the user.

## App architecture

Inside the app, `src/` splits into six concerns.

| Module | What lives there |
|--------|------------------|
| `domain/` | Re-exports `rustman_core::domain`, so `crate::domain::…` paths keep working. |
| `state/` | Mutable runtime state. `RequestTabState` and `TabSnapshot` (`tabs.rs`), `AppSession` (`session.rs`), sidebar and Git panel state. This is the in-memory model the UI draws and the reducers change. |
| `services/` | `curl`, `import`, `websocket`, `vcs` and `repos` re-export the crates above, and `http` re-exports `rustman-http` plus the app's `HttpResult`. `storage` re-exports `rustman-store` and fixes the session type to `AppSession`. `update` re-exports `rustman-update` when the `self-update` feature is on. The app's own: `format.rs` (response search and paging, plus re-exports of `rustman_core::text::{pretty_json, pretty_xml}` and `rustman_formats::html`), `files.rs` (reading picked files without trusting their reported size, so `/dev/zero` and FIFOs are refused), and `spreadsheet.rs`. |
| `app/` | The core. `mod.rs` holds `AppState` and the `update()` entry, `boot.rs` builds the first state from SQLite and the shared service, `session.rs` persists the session (debounced, written on the store thread), `store.rs` queues GUI writes on the storage thread, `request_ops.rs` sends the active tab through `Service::send_draft`, `ipc.rs` hosts MCP over the local socket and tracks clients, `subscription.rs` wires events, and `update/` holds the per-message reducers. |
| `ui/` | View code only. It reads `AppState` and emits messages. It never mutates state. |
| `jobs/` | Background task bookkeeping. `JobManager` (`manager.rs`) is a per-tab generation and cancellation slot table keyed by `JobKind`. |

### The update loop

It is a normal iced Elm app. One `AppState`, one `Message` enum (`src/message.rs`), one `update(&mut AppState, Message) -> Task<Message>` reducer, and one `view(&AppState) -> Element<Message>`. The reducer fans out by message family into the handlers under `src/app/update/`.

Side effects never run inline in the reducer. They go out as `Task::perform(future, map_to_message)` and come back into `update()` as a new message when they finish. Sending a request, connecting a WebSocket, Git work and downloading an update are all tasks; SQLite writes go to the store thread (see Persistence).

`src/app/subscription.rs` wires the rest: the global key listener (only window close while a dialog is open, so keys can't act behind it), Tab focus cycling, modifier tracking, a WebSocket stream per connected tab, the autosave tick while the session has unsaved changes, the store thread's failure feed, a 33 ms frame tick only while a request is loading, and the tree drag gesture events only while a drag is in progress. The key guard widget (`ui/widgets/key_guard.rs`) takes Ctrl/Cmd+Enter, L, K, S, `/`, Tab and PageUp/PageDown before a text field or code editor sees them, so Ctrl/Cmd+Enter sends instead of inserting a newline in the body.

Background jobs are superseded, not raced. `JobManager::start` cancels the slot's previous token, bumps the generation, and hands back a new token. When a result lands, the handler drops it unless the generation still matches. That is how a second Send on the same tab cancels the first, and how a late result of a cancelled request, parse or format is thrown away.

### Local workbench

`state/workbench.rs` separates transient, per-tab page state from local design data. The two optional session fields hold a dictionary and request designs. A draft is keyed by tab ID until first save. Save As copies the notes and fixture and drops the link to the original case collection. Session snapshots share authored text through `Arc` and omit entries with no matching request or tab. The normal store thread writes the snapshot. These notes, fixtures and dictionary stay out of collection serialization and Git. Cases are regular saved requests in a separate collection, with their own IDs, so collection-level settings must be configured there.

`app/update/workbench.rs` starts a per-tab Mock with an explicit action. Axum binds to an ephemeral IPv4 loopback port with a unique route, serves an immutable plan of bounded responses, then shuts down on stop, replacement or tab disposal. Session restore never starts a listener. Opening the URL creates a fresh draft. Runner tasks refresh their shared service snapshot through the store queue before resolving IDs and never broaden a missing single-request scope. The current and historical result lists render 25 rows per page.

`services/contract/mock.rs` compiles enabled rules and shared response bytes on a worker at startup. Requests match the first enabled rule whose predicates pass, with the flattened beta.50 response as fallback. Only a plan with body predicates reads the body (256 KiB, three seconds). The route prefix is unique to one activation. A per-listener semaphore bounds in-flight requests and cancellation interrupts delays.

`state/workbench/models.rs` holds the request model and independent responses keyed by stable IDs. Source, field type, required flag, example and description are authored locally. Inference copies structure only. A per-tab Model job rejects stale results. Field and inline JSON Schema validation runs on blocking workers, with references disabled. The optional desktop Send check uses the sent request and response and appends results alongside script assertions in the UI. It leaves service history, CLI and runner semantics unchanged. The default send path skips payload capture and validation. The limits are 32 KiB per authored sample or schema and 512 KiB per complete debug body.

The view constructs only the active page. For text, JSON, XML and HTML request bodies exceeding `VIEWER_PAGE_BYTES`, the initial preview is a UTF-8 prefix up to 2 KiB. Send, Save and full editing use the original buffer. Response paging remains separate.

### Sending a request

`request_ops::send_request` builds the tab's draft and active environment, then calls `Service::send_draft`. The service runs the global and request pre-request scripts, resolves `{{variables}}`, checks the network policy, executes through `Runner`, runs the test scripts against what was sent, persists environment changes and appends history. The task still owns the tab's `JobManager` token, so a second Send cancels the first and a stale generation is dropped when its outcome arrives.

Client certificate references live in the local session settings. The shared Runner uses the resolved request's HTTPS origin, including its effective port, to select an identity. It reads bounded PEM files on a blocking worker and builds a direct, server-verified client with the usual TLS version and HTTP settings. The original origin can reuse that client within a redirect chain. Once the chain crosses an origin boundary, all remaining hops use the ordinary client. The clients share a cookie jar. PEM contents stay in memory, and the file references stay in local settings.

GUI code does not rerun scripts in the reducer. `AppMsg::HttpResponse` applies the returned `SendOutcome`: response, test results, script logs, environment, history summary and failure text. MCP and CLI enter the same service directly; IPC wraps the same RPC dispatcher. This is the single business pipeline behind all three entry points.

HTTP Digest credentials are separate from Basic credentials and use the same variable resolver. The transport sends the Digest header after a supported 401 challenge at the original origin. It retries once within the request timeout when the request body can be replayed. Git and default collection exports omit literal Digest passwords. MCP masks them in default request and cURL output.

NTLM credentials also belong to the saved request or draft. The dedicated Hyper HTTP/1.1 path keeps one socket from the probe through Negotiate and Authenticate, so it can send `HEAD` requests until the server accepts the credentials and only then send the user's method and buffered body. It uses SSPI's NTLM implementation, verified TLS, the bounded response decoder and the shared cookie jar. It rejects insecure-certificate mode, matching client certificates and multipart uploads. It bypasses proxy and pool settings and returns redirects instead of replaying the authenticated request. Authorization tokens and challenge bytes are marked sensitive and never enter user-facing errors. cURL `--ntlm` imports username, password and domain; export refuses the scheme. Git, default exports and MCP mask the literal password.

OAuth 2.0 profiles store the endpoint, grant settings, and an exact resource origin in the local session. Requests carry a profile ID. The native credential store holds client secrets and refresh tokens using a key derived from the profile ID and configuration. The service generates bearer headers only at send time. The loopback browser flow checks OAuth state and can use PKCE S256. Token endpoints use verified connections and reject redirects. The shared transport drops authorization when a redirect crosses origins.

OAuth 1.0 credentials belong to the saved request or draft. After variable resolution, the HTTP transport signs the built request using RFC 5849 HMAC-SHA1. It includes duplicate query pairs and any URL-encoded form body that actually goes on the wire. Each send gets a fresh nonce and timestamp. The transport clones the request for redirects before adding the OAuth header, so even a same-origin redirect carries no signature. Default native exports and git omit literal OAuth 1.0 credentials. MCP masks them in request results, and cURL and Postman exports omit the OAuth 1.0 auth scheme.

AWS Signature V4 credentials belong to the saved request or draft. The shared transport signs a fully buffered HTTP request using the explicit region and service, canonicalizes the URI, query and selected headers, and returns signed redirects instead of replaying that signature elsewhere. S3 requests send the payload hash. Multipart and streaming bodies are rejected because their final bytes cannot be signed safely. Default exports, Git and MCP mask literal access keys, secret keys and session tokens.

### Persistence

There are two storage layers and they are not equals.

1. **SQLite (`rustman-store`) is the source of truth.** Collections, requests, environments, history, and the session blob are read at boot and written on every change. A `SavedRequest` is serialized whole to JSON and kept as a row. The data directory is `dirs::data_dir()/rustman` (`~/.local/share/rustman` on Linux), and the CLI reads the same one unless given `--data-dir`.

   Boot reads everything in one snapshot before the first frame, then hands the connection to a `StoreThread` (`app::store`). From then on every write is queued there as one transaction, in order, so the UI thread never waits on SQLite; a failure comes back as `AppMsg::StoreFailed` and shows in the status line. The session is snapshotted on the UI thread but serialized and written on the store thread, 1.5 s after the last change (`session::AUTOSAVE_PAUSE`), and switching tabs writes nothing. `session::save_before_exit` writes the session only if something changed and waits for it before the process ends. Only one process writes a data directory: a second one, or a build older than the database's schema, opens it read-only and says so.

   When the GUI owns the data directory, `Service::from_store_thread` gives the in-process MCP handler the same writer queue as the window. There is one SQLite connection and one ordered writer, and the directory lock keeps every other process out. A headless MCP server takes the lock itself with `Service::open_owned`. If the lock is held, `rustman-mcp` retries the GUI's IPC endpoint instead of opening a second writer.

2. **The git store (`rustman-git`) sits on top of SQLite as a version layer.** It is a git repo with one pretty-printed `{collection_id}.json` per collection (the `Collection`, its requests and its folders) and a `global.json` with the global scripts. Commits are manual; there is no commit on save. The store is two way: restore reads a commit's collections back into SQLite and the live state, and clone, open folder, pull and branch switch read the working tree back through `load_collections_from`. Clone, fetch, pull and push run through your system git, so they reuse your SSH keys and logins. Branches, the working diff, the log and multiple repos are wired in the Source Control panel.

   - Files are written atomically with secrets blanked by `rustman_core::secrets::strip_collection_secrets`: bearer tokens, Basic passwords, API key values, JWT secrets, cookie values and credential header rows. A value that is only `{{variable}}` placeholders is kept. Query params are not touched.
   - Reading back runs `vcs::keep_local_secrets`, so a blank from git never replaces a value kept locally.
   - Collection ids are validated before they become file names. A file Rustman can't read as its own collection is never overwritten, deleted or treated as a removed collection.
   - Git jobs run one at a time (`app/update/git/jobs.rs`) and a stale result is dropped. System git runs with `GIT_TERMINAL_PROMPT=0` and is killed after 10 minutes, and credentials are removed from its error messages.
   - `vcs::checkout_branch` in `Checkout::Safe` mode refuses while anything is uncommitted; the panel then offers commit or discard. After a pull, branch switch or restore, clean tabs reload in place and edited tabs offer Reload or Keep mine.

### Git identity

`state::git::commit_identity` picks the author. If both name and email are set in Settings → Git, they are used. Otherwise it is `user.name` and `user.email` as `git config` resolves them in that repo, conditional includes and the global config included (`vcs::resolve_identity`). With neither, the commit is blocked with a message saying where to set it. There is no hardcoded fallback, and Rustman never writes git config.

### Import preview and undo

The file picker parses into an `ImportOutcome` off the UI thread. The service compares request content and folder paths after removing generated IDs and sort order. Preview operates on the proposed import only. On confirmation the GUI and MCP share the service import path. Native ID conflicts retain the GUI's existing replace/copy flow.

SQLite schema v9 records batch IDs, timestamps, modification flags and item membership in the same savepoint as the imported rows. The journal holds no request bodies or credentials. Triggers flag edits and new children. Undo checks the batch again inside the write transaction and deletes only imported roots. Request batch operations validate a working snapshot, check its revision and submit one change set to the store.

## Testing

Run `cargo test --workspace --all-targets`, and again with `--no-default-features`; CI runs both.

### Golden format tests

`src/golden_tests.rs` pins every format Rustman writes to disk or exports: the DB rows and schema, the session, native collection exports, the git working tree, the Postman export and the git repo registry. The fixtures are in `tests/fixtures/golden/`. Each one has two tests: it reads back through the real entry point and re-saves without loss, and today's serializer, fed the builders in `test_support`, produces exactly that file. `legacy/` holds hand-written copies of files older builds wrote, so files users already have keep loading. They are only read.

A golden test that fails means a saved file changed shape. Fix the code, unless the format change is intended. Only then:

1. Copy each golden it changes to `legacy/<name>_<yyyy_mm>.json`.
2. Run `RUSTMAN_BLESS=1 cargo test` to rewrite the goldens. It is refused when `CI` is set.
3. Run `cargo test` again without it, and review the diff under `tests/fixtures/golden/` before committing it.

Never bless to make a refactor pass.

### Fuzz and property tests

`crates/rustman-formats/tests/fuzz_curl.rs`, `fuzz_import.rs` and `fuzz_html.rs`, and `crates/rustman-core/tests/fuzz_template.rs`, drive the parsers with a seeded generator, so every run is deterministic. They check three properties: no input panics (release builds abort on panic), large inputs parse in linear time, and a request exported as cURL imports back as the same request. `RUSTMAN_FUZZ_CASES` scales the case counts up for long runs; the defaults keep each test under two seconds in a debug build. rustman-engine has its own fuzz tests in its repo.

### Wire tests

`crates/rustman-http/tests/wire.rs` sends requests through the real transport to a one-shot server on a free local port and checks the raw bytes it received: headers, query strings, bodies, multipart, redirects and response decoding. `websocket.rs` does the same for WebSocket. In the app, `request_ops` has a test that sends with scripts to a local server and checks that `set_env` and `set_body` reach the wire.

The other integration suites are `rustman-store/tests/` (storage, workspace, data directory), `rustman-git/tests/vcs.rs`, `rustman-cli/tests/cli.rs`, `rustman-service/tests/` (send/script/history parity, workflows and ownership), `rustman-ipc/src/server.rs` (handshake, token, framing, presence) and `rustman-mcp` (72-tool discovery, resources, prompts, structured errors, HTTP bearer/Origin checks and loopback binding).

### CI and lints

`.github/workflows/ci-iced.yml` builds the release app and AppImage on Linux x86_64 and aarch64, checks the `--no-default-features` build, runs the tests in both feature sets, and lints. The lint policy:

- Every crate in `crates/` must pass `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`, with the curated pedantic set in the root `[workspace.lints]` and `clippy.toml`. `unsafe_code` is forbidden and `unreachable_pub` warns.
- The app package doesn't opt into `[workspace.lints]` yet. Workspace-wide fmt and clippy run in CI as information only (`continue-on-error`) until it does.

## Decisions worth remembering

### The editor fork and the engine live in their own repos

Two dependencies are separate repos under [rust-man-org](https://github.com/rust-man-org), used as Cargo dependencies pinned by tag. Contributors clone only this repo; cargo fetches both on the first build.

- **[iced-code-editor-rustman](https://github.com/rust-man-org/iced-code-editor-rustman)** is a fork of [LuDog71's widget](https://github.com/LuDog71FR/iced-code-editor). It carries Rustman's patches (text buffer and canvas performance, cursor, selection and theme fixes) and a trimmed iced feature set without `highlighter`, so `two-face` and its embedded syntax and theme assets aren't built. The editor highlights with syntect on pure Rust `fancy-regex`, so there is no oniguruma C dependency. Its `locales/` dir is load bearing for its i18n. Rustman declares the crates.io dependency and redirects it with `[patch.crates-io] iced-code-editor = { git = ..., tag = "v0.3.13" }`, so every build compiles the fork, never the registry version.
- **[rustman-engine](https://github.com/rust-man-org/rustman-engine)** is the scripting language, a git dependency pinned to `tag = "v0.1.1"`.

A build only moves when a tag in `Cargo.toml` moves. To bump either: push the change to its repo, tag it, update the tag here, and build once so `Cargo.lock` records the new commit (`cargo update -p rustman-engine`, or `-p iced-code-editor`, refreshes just that entry).

For local work against a checkout, override the pin instead of editing the dependency: swap the `iced-code-editor` entry in `[patch.crates-io]` to `{ path = "../rust-man-org/iced-code-editor-rustman" }`, and add:

```toml
[patch."https://github.com/rust-man-org/rustman-engine"]
rustman-engine = { path = "../rust-man-org/rustman-engine" }
```

Things to watch. A newer upstream editor has to be re-forked and re-tagged by hand; `cargo update` never bumps it. No test pins the fork's API, so a re-fork that changes the `Style` fields or the `Message` type could break `ui/theme.rs` and the editor message wiring. The engine evolves with the app: a new built-in is a commit there, a new tag, and a tag bump here. Keep both as plain Cargo dependencies, with no submodules and no committed sibling path deps, or clone-and-build breaks for contributors.

### Large responses

A multi-megabyte response must not crash the UI, exhaust memory or freeze the editor.

- `ReqwestTransport` decodes the response a chunk at a time. A regular send stops just past the preview cap, which defaults to 10 MB. `body_stored` marks a capped preview. Text keeps the prefix, while an oversized binary body skips the in-app preview.
- **Send and save** chooses a destination before the request runs. The same transport writes decoded chunks to a private sibling file and retains only the preview in memory. It replaces the destination after a successful read and flush. Cancellation, request timeout, read errors and disk errors discard the staged file. Progress counts decoded bytes and shows a total when known. The destination is local to the send and stays out of request history, RPC and exports.
- Bodies are never pretty-printed on the async runtime; the UI does that on a blocking worker. The viewer pages through the body, and search covers the whole body held.
- The spreadsheet preview reads the first 200 rows and 26 columns of the first sheet.

The viewer pages through the retained preview. The saved file holds the full body.

### Release profile

The release profile uses `opt-level = 3`, `lto = true`, `codegen-units = 1`, `strip = true` and `panic = "abort"`. With `panic = "abort"` there is no per-task isolation: a panic kills the whole process. So a fallible path returns an error instead of calling `.unwrap()`, and the parsers are fuzzed for panics.

### Not leaking the URL in errors

reqwest's top-level error message echoes the request URL, which can carry a secret, and hides the real failure. `rustman-http`'s `SendError` prints a short category (timeout, connection failed, too many redirects, and so on) with the deepest source in the error chain. That surfaces the real cause, like an invalid certificate, and skips reqwest's URL-bearing message.

### Env var expansion preview

The URL bar shows the expanded URL under the field, so you see what `{{variable}}` resolves to before you send. The preview and the wire both go through `rustman_core::template::resolve_url`, so they can't disagree.

The URL editor is one line while at rest. Focusing it grows it into a wrapped textarea and losing focus collapses it back; Enter is dropped either way, and the viewport scrolls horizontally with a wheel, trackpad or a selection dragged to an edge. The editor still routes cURL and HTTPie pastes to the importer before the clipboard contents enter the field.

### Workspace layout

The icon rail and request strip share the theme's `rail` color. The sidebar, title bar and status bar use `sidebar`. The active request opens onto the editor's `canvas` with a 2 px accent at its top edge. The close button appears on hover and covers the unsaved dot without moving the label. Header and parameter rows use the quieter `table_rule` color so pane boundaries remain visible.

The split uses the width left after the sidebar. Side-by-side mode stacks below 820 px scaled by the font setting and returns automatically. Drag messages identify the visible axis, so resizing a temporary stack leaves the saved request width intact. With `adaptive_panes` set, a missing dimension means automatic sizing (48% of the width up to 640 px, or 42% of the height). Older sessions migrate the original 520 and 320 px defaults to automatic sizes and keep other dimensions or the legacy ratio. Headers and Params share a window-local column percentage. The fixed header reuses the sidebar splitter and leaves the focusable inputs in place when a value overflows.

The session stores the palette by index. The original eight themes keep their slots, followed by Apipost, Postman and Reqable in light and then dark mode. Appearance groups each client pair in a single card. Original dark themes share the Light palette and remember the last dark selection. System mode reads the current appearance on startup and when enabled, then subscribes to iced theme changes only while active. Unknown modes keep the displayed palette. Active tabs can use a secondary accent independently of the Send button.

Density offsets sidebar, table and pane tab heights by −4, 0 or +6 px. The virtualized collection tree uses the same row height for its visible range, spacers and hit areas. Standard density and manual color mode are the defaults for older sessions. Workspace scrollbars use a 3 px thumb on a 6 px rail. The embedded editor keeps its own drag target and uses a lower idle opacity.

The request strip caches fitted titles by name, method and scaled text sizes. The collection tree measures its labels at the same size it uses for display and reserves space for the disclosure arrow, folder icon and row actions. Both use `tree_label::Measured`, which reserves one em for glyphs missing from the bundled interface fonts so Chinese titles leave room for controls.

Collection search uses the same virtualized tree. Its cache includes the query and, while filtering, request URLs and a temporary set of collapsed nodes. Clearing the query returns to the saved expansion set. The tab label, meta row and Save dialog use `RequestTabState::display_name` without changing the stored title.

Response maximization and JSON disclosure live in the per-response inspector. The Parse job applies masking and long-string folding to a parsed copy before paging and search. Tree and Diff mask independently, comparing original values before formatting changes. Raw and full-body actions retain the original data.

### The request meta row

The 24 px `layout::meta_bar` sits between the tab strip and the URL row. Its left side is the request title, a pencil hint and the saved request's collection/folder breadcrumb; an unsaved tab shows its route without the scheme, query or fragment. Clicking the title turns it into an inline one-line editor seeded with the current name (`New Request` starts empty). Every keystroke retitles the tab, any other tab open on the same saved request, and that request's tree row; Enter or a click outside commits and writes one `RenameRequest` change, Escape restores the original, and an empty commit falls back to the original name. The editor's own undo/redo handles Ctrl/Cmd+Z while focused, so the request history is not touched, and the title editor is one of the key guard's untracked inputs. The row's right side carries the environment chip and the controls that used to follow Send: Send and save, and the import/cURL menu; a WebSocket tab shows only the environment chip. Ctrl/Cmd+S uses a typed title as the Save dialog's default name.

Header and query parameter values are edited the same way. Clicking a value cell opens a wrapped textarea seeded from the row (the caret lands after the text), the table row grows to the wrapped height, and the editor scrolls inside past 120 px. The row keeps the canonical value: every edit writes back (a parameter edit also rewrites the URL), and leaving the cell collapses it. A value is one line on the wire, so Enter is dropped and pasted line breaks are stripped; values too large for an inline cell keep their preview row instead.

### Interface language

The app stores the language in `AppSession` and passes it to views with their theme tokens. English is the default for old sessions. Translate UI labels at the point of display and keep saved names, protocol identifiers and request data in their original language.

### Scheme defaulting happens after substitution

A URL typed without a scheme (`api.example.com/x`) still gets one: `http://` for `localhost` and its subdomains, loopback, RFC 1918 and IPv6 unique-local addresses, `https://` otherwise. `resolve_url` does that after `{{var}}` expansion, not before.

The order is load bearing. A template like `{{API_BACKEND}}/graphql` has no literal scheme, so defaulting first prepends `https://`, and if the variable holds a full URL, substitution then adds a second one: `https://https://api.example.com/graphql`, which resolves a host named `https`. An env var may hold a bare host or a full URL, so only the expanded string can tell whether a scheme is missing. `resolve_url` is unit tested against both shapes.

## Rough edges I know about

- **`TabSnapshot::from` copies the request fields by hand.** `RequestTabState::to_request` is the one conversion for sending, saving and history, but the session snapshot still lists every field itself. A new field on `RequestTabState` has to be added there by hand, or it won't survive a restart.
- **Timeout is global only.** `default_timeout_ms` lives on `AppState`, is editable in Settings → General, and round trips through the session. `request_ops` turns it into the `SendOptions` timeout, and a value under one second means 30 s. `SavedRequest` and the tab have no timeout field. See the roadmap.
- **The Save dialog always writes a new request.** It mints a fresh id, so saving an already saved tab through the dialog makes a copy and leaves the original where it was. Ctrl/Cmd+S on a saved tab updates it in place.
- **Startup does work it could defer.** A restored session builds every tab's code editors at boot, including tabs never opened, and the first editor's font fallback search and the syntect setup run on the UI thread.

## Feature status

| Feature | Status | Notes |
|---|---|---|
| HTTP methods | works | Full reqwest send path through `ReqwestTransport`. |
| Environment variables (`{{var}}`) | works | The sidebar keeps one editor per expanded environment ID. The session saves only the IDs for expansion and rebuilds the rows from stored variables on launch. `rustman_core::variables` merges Request, Local, Iteration, Environment, Collection and Global scopes in that order. Values resolve recursively with cycle, missing-name and depth diagnostics. GUI, CLI and MCP use the service snapshot; runtime overrides never change the saved environment. Common `{{$...}}` dynamic values are supported. Unknown names stay as written. Applied to the URL, params, headers, auth fields, form fields, JSON/Text/GraphQL bodies and WebSocket URLs. |
| Bodies | works | JSON and GraphQL imply `application/json`, Text implies `text/plain`, unless a header row or script sets `Content-Type`. Legacy forms use URL encoding until an enabled row holds a file. Explicit multipart forms also send text-only rows as multipart. |
| File upload (multipart) | works | The file is read (devices, FIFOs and oversized files refused), stored base64 on the field, and sent as a part with a Content-Type guessed from its extension. Fully in memory, no streaming. |
| Auth (Bearer, Basic, Digest, NTLM, API key, Cookie, JWT HS256) | works | Values go through `substitute()`. The Auth tab's header replaces a header row with the same name. The Headers table also shows preemptive headers as a derived row (`AUTH_ROW_ID`, never stored as a header): editing it writes back to the auth settings, toggling or deleting it turns auth off, and undo checkpoints the auth fields. Digest and NTLM derive their `Authorization` headers inside the transport. |
| WebSocket | works | A `ws://` or `wss://` URL switches the panel to WebSocket mode. Events stream in over a subscription per connected tab; binary frames show as size and hex; the list keeps the newest 1,000 messages. The URL comes back with the session, but the connection doesn't. |
| Import cURL | works | Shell splitting for bash, Windows cmd and PowerShell, option grammar and flag handling in `rustman-formats` (`curl/`). Pasted into the URL bar, or Ctrl/Cmd+I from the clipboard. Unsupported options are reported as notes. Unit and fuzz tested. |
| Import HTTPie | works | Detected from the URL bar like cURL. |
| Import Postman v2.0/v2.1 | works, partial | Collections and standalone environments. The import report lists execution limits. Original Postman metadata, JavaScript events and response examples are preserved locally. Collection variables stay in collection metadata and resolve from Collection scope; standalone Environment values override matching names and missing names fall back to Collection. A collection import does not synthesize an Environment. [Compatibility guide](POSTMAN_COMPATIBILITY.md). |
| Import OpenAPI | works | OpenAPI 3 and Swagger 2, JSON or YAML, from the file picker or a URL. Bodies, path/query/header params, tag folders, servers as environments, form and multipart fields, and security schemes mapped to Bearer, Basic or API key (OAuth2/OpenID as Bearer). Unsupported schemes are listed in a warning. `trace`, `query` and `additionalOperations` extension methods import as their own HTTP methods. |
| Import Bruno | works | Classic `.bru` project folders, OpenCollection YAML projects, single-file Bruno JSON exports and standalone `.bru` requests. Folders, collection and folder auth and headers, environments, query and path params, and JSON, XML, GraphQL, form and multipart bodies. JavaScript scripts and tests are skipped with a warning. Directory walks skip symlinks and cap reads at 32 MiB. |
| Import from URL | works | OpenAPI, Postman, single-file Bruno and Rustman collections from a URL, with a header and `{{variables}}` from the active environment. Collections remember their source and can be refreshed in place. |
| Export cURL | works | Method, URL, headers, cookies, body, and every auth type, shell escaped, in a copyable dialog. `{{variables}}` filled in by default, or kept. A GET with a body stays a GET; a GraphQL body is exported compiled, with the Content-Type the app sends. |
| Export Postman v2.1 | works, partial | Folders, params, headers, auth, bodies and file references. Cookie auth goes out as a `Cookie` header. Original Postman metadata and credentials are available with the private "Include secrets" option. |
| Export Rustman JSON | works | Lossless; one collection or all of them. Same "Include secrets" switch. |
| Git for collections | works | Source Control panel with manual commit, log, restore with a confirmation, branches with a safe checkout, working diff, multiple repos, and clone, fetch, pull and push through system git. Secrets stripped from commits and kept locally. SQLite stays the source of truth. |
| Git identity | works | Settings → Git override, else the repo's resolved git config. No hardcoded fallback. |
| Pre-request and test scripts | works | `rustman_core::script::prepare` and `run_tests` run the global script, then the request's own, through the `rustman-script` `Engine`, and apply the effects (`SetHeader`, `SetBody`, `SetEnv`, `Test`, `Log`). Variables are expanded after the pre-request scripts. Results and the Console show in the Tests tab. |
| Imported Postman JavaScript | works, partial | Collection, folder and request events use bounded QuickJS in a disposable helper process. The versioned bounded-pipe protocol exposes only typed script input/output and `pm.sendRequest` host calls. The parent owns live variables, the shared send pipeline, credentials, Cookies, store writes and cancellation. Native URL matching attaches Cookies, JS and network deadlines are independent, and `pm.info.iteration` carries the real Runner iteration. Cookie creation attributes round-trip, and Cookie values are removed from logs. Advanced Chai extensions, Unix rlimit, Windows Job Object and three-platform release verification remain open. |
| Collection Runner | works, partial | GUI, CLI and MCP use one service engine for collection, nested-folder or explicit-request selection, iterations, data files, scheduler-level delay, concurrency, environment isolation, stop-on-error, pause/resume and cancellation. A JoinError becomes a failed request. Concurrent runs do not persist Environment, Collection or Global script writes. Migration 8 persists up to 100 redacted RunState records; GUI and MCP list, inspect, clear and rerun failures, and reports render from the shared model. Desktop scenarios add guards, repeat counts and waits per step. Nested control blocks remain open. |
| GraphQL Explorer | works | Schema introspection reuses authentication, variables, TLS, proxy, Cookie and cancellation. Types, fields, arguments, documentation, completions and server errors are shown. Any endpoint or auth identity change clears the transient cache and stale asynchronous results are rejected. |
| Scripting built-ins | works | `env`, `set_env`, `header`, `headers`, `set_header`, `cookie`, `body`, `set_body`, `url`, `test`, `print`, `contains`, base64, `jwt_decode`, `json_parse`, `json_stringify`, and AES-256-GCM. Structural `==`, nesting capped at 256, strings at 16 MiB. No loops, no user-defined functions, no regex. |
| Command line runner | works | `rustman-cli run`; see the crate table. Each release ships `rustman-cli` archives beside the app, and it reads collection files, Bruno project directories or a saved collection. |
| MCP server | works | `rustman-mcp` with 72 tools, resources and prompts over STDIO, loopback Streamable HTTP or the GUI's local IPC endpoint. Pollable SSE sessions expose bounded raw and parsed events. See [MCP.md](MCP.md). |
| Closing a tab with unsaved edits | works | The dialog offers Save changes (in place when the tab already has a home, through the Save dialog for a new tab, then closes), Discard changes, or Cancel. |
| Linux AppImage | works | `packaging/linux/build-appimage.sh` builds `RustmanX-linux-<arch>.AppImage` for x86_64 and aarch64 with the RustmanX desktop entry (without `TryExec`, plus `X-AppImage-*` metadata), icon and `libz`, using pinned appimagetool 1.9.1 and type2-runtime 20251108 checked by SHA-256. `appimagetool -u` embeds `gh-releases-zsync` update info and writes the matching `.AppImage.zsync`. |
| Self update | works | Checks GitHub releases, uses the system/local proxy for traffic, falls back to public mirrors when GitHub is slow, verifies every downloaded archive or AppImage against GitHub's `SHA256SUMS`, refuses a version that isn't newer, then installs and offers a restart. A signed macOS `.app` bundle installs the release DMG instead of patching one binary: the staged whole app is checked with `codesign`/`spctl` and must match the running app's signing identity before the bundle is swapped and reopened through LaunchServices; a Linux AppImage renames the new file over `APPIMAGE`; elsewhere `self_replace` swaps the binary and MCP server. Settings → About carries the whole sequence (check, download and install, restart); the status-bar chip always shows the next step — Check for updates, Install update, download percentage, Restart to update, or click to retry after a failure. |
| Content-Type suggestions | works | A header row named `Content-Type` offers a list of 29 common values. |
| Duplicate a request | works | "Duplicate" in a request's sidebar menu saves a copy into the same collection as `<name> copy` (numbered when taken), opens it, and starts a rename. `SavedRequest::duplicate_in` copies every field but the id. |
| Collection tree expansion | works | Sessions store expanded collection and folder IDs, including hidden descendants. Search uses separate temporary state. |
| Rename in the collection tree | works | Long names wrap in the inline editor while short names fit on one line. The tree accounts for the editor's added height when deciding which rows to build. Enter or an outside click saves. Escape restores the original name. |
| Request title in the meta row | works | The half-height row under the tab strip shows the request name and the saved request's collection/folder path. Clicking it opens an inline editor: typing retitles every tab on that saved request and its tree row live, Enter or an outside click writes one rename, Escape restores the original, and an empty title falls back to the original name. The environment chip, Send and save, and the import/cURL menu sit on the same row, where they no longer crowd the URL field. |
| URL bar growth | works | A `focus_watch` widget reads the text editor's own focus state after each event and reports it, so the field expands into a wrapped textarea while edited and collapses when the focus leaves. Height follows the wrapped line count, capped at `URL_MAX_HEIGHT`. Enter is still dropped, so a URL can hold no line break. |
| New tab from the clipboard | works | Right-clicking the **+** button reads the clipboard into a tab it makes first: a curl or HTTPie command is parsed there, a bare URL becomes its address, anything else is refused with a status message. |
| Reorder tabs | works | The strip tracks horizontal drags locally after 4 px. Neighbours slide aside at their midpoints. Only a changed drop publishes `TabDropped` to reorder the session. Losing window focus cancels the preview. |
| Tab strip menu | works | Close one, others, all or either side. `request/batch.rs` snapshots tab IDs in order and resumes after each unsaved-change or Save As dialog. Cancel stops the remaining work. Force close asks once when it would discard edits. Save all returns focus to the original tab. Right-click a tab: "Duplicate tab" opens an independent unsaved copy of it beside the original, in front, with the cursor in its URL; "Copy as cURL" puts that tab's request on the clipboard without switching to it (`{{variables}}` filled unless the cURL dialog's keep-variables setting is on). Actions always target the tab the menu named, which need not be the active one. |

## Local automation

The desktop stores up to 64 scenario definitions in the session. Steps reference saved HTTP request IDs. Adding a step copies that API’s visual checks. Copying steps from another scenario produces independent settings. Empty definitions and check lists are omitted for compatibility. The input file and runtime bindings are transient. The view pages through request choices, steps and result rows (16, 8 and 12 at a time).

`Service::start_scenario` validates the plan and schedules at most 1,000 positions serially through the existing runner. The scheduler checks conditions before waiting or sending, counts skipped positions separately and resets captures on each iteration. Request scripts run with isolated environment, global and collection writes. HTTP cookies still use the regular transport. Missing required extractions block later sends in that round. Rerun the full scenario to rebuild its bindings. Ordinary collection runs retain their concurrency settings.

`rustman_service::automation` evaluates up to 32 checks per step on a worker. It parses a complete text response of at most 512 KiB once for enabled JSON checks. Captures are limited to 128 values of up to 8 KiB each. Manual sends use the same evaluator alongside model and script tests. Scenarios retain report metadata in the existing local run history. They suppress raw responses, URLs, script logs and dynamic script labels. User-authored names, key paths and numeric thresholds can appear in reports.

## Roadmap

Roughly in order of how much it matters to users. The user-facing version, with the bigger features, is the [roadmap section on the site](https://rust-man-org.github.io/rustman/#roadmap). This list is the implementation view plus internal work.

### 1. Browser capture for flows

The desktop scenario editor runs saved HTTP requests. For browser capture, open a browser from the app, record what it fires, and write it into a flow. Rustman has no embedded webview, so capture needs an external browser plus a proxy or a CDP-style hook. Unstarted and unscoped.

### 2. Finish the git story

- Commit on save or delete, as an option.
- A `.gitignore` written at init.
- One file per request instead of one JSON file per collection, so reordering a request stops rewriting the whole file and two people editing different requests stop colliding.
- Conflict handling. A conflicting pull has to be resolved in a terminal today, and the app reads the result back.
- Stable ordering so commits stop churning when nothing really changed.
- Treat secrets in query params, which stripping leaves alone because a credential can't be told from a param's name.

### 3. More import and export

HAR import, and HAR or OpenAPI export. An in-app collection runner can reuse the CLI's loop.

### 4. Variable scopes

The shared resolver and Postman Collection/Global persistence are implemented. Remaining work is a first-class editor for every script-created scope and richer Runner Local-variable controls.

### 5. Per-request timeout

Saved requests and tabs already carry a per-request timeout. Remaining network work is richer per-request proxy, TLS, certificate and failure-diagnostic controls.

### 6. Grow the scripting engine

The additions scripts keep needing: loops and list helpers (there is no way to walk a JSON array), regex, arithmetic beyond `+` and `-`, and standalone hash and HMAC built-ins. Each one is a change in [rustman-engine](https://github.com/rust-man-org/rustman-engine), a new tag there, a tag bump here, a row in the built-ins table, and a line in the LLM prompt on `docs/scripting.html`. The prompt is what an LLM gets as context, so a built-in missing from it doesn't exist as far as generated scripts go.

### Hygiene

Put the app package on `[workspace.lints]` so CI's fmt and clippy can enforce it like the library crates, and defer the startup work listed under rough edges.
