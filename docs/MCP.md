# Rustman MCP architecture

Status: implemented and covered by automated tests. This document describes the
code that ships, not an aspirational design. The architecture of the app itself
remains documented in `docs/DEVELOPMENT.md`.

## 1. Goal

Expose Rustman's workspace and its API-workflow primitives over the Model
Context Protocol without creating a second API client. The GUI, CLI and MCP
server must use the same domain model, templating, HTTP transport, scripting
engine, storage and redaction rules.

Rustman remains native Rust. The MCP runtime does not depend on Node.js and does
not simulate GUI input.

## 2. Workspace layout

| Layer | Crate | Responsibility |
|---|---|---|
| Domain and ports | `rustman-core` | collections, requests, environments, history, templates, secrets, `Runner`, script preparation and tests |
| HTTP | `rustman-http` | `ReqwestTransport`, streaming decoded-body cap, TLS, redirects and the URL guard hook |
| Scripts | `rustman-script` | the one scripting host, backed by `rustman-engine` |
| Storage | `rustman-store` | SQLite schema, `StoreThread`, workspace/history/session ports, `DataDirLock` |
| Formats | `rustman-formats` | cURL, Postman, OpenAPI and native import/export |
| Application service | `rustman-service` | workspace CRUD, send pipeline, runs, imports/exports, diagnostics, permissions, redaction and JSON-RPC dispatch |
| Local transport | `rustman-ipc` | Unix socket / Windows named pipe, length-prefixed JSON, handshake, token and permissions |
| MCP server | `rustman-mcp` | rmcp tools/resources/prompts, STDIO, Streamable HTTP and backend selection |
| CLI | `rustman-cli` | `rustman-cli run`; now executes through `rustman-service` |
| GUI | `rustman` | iced reducer, views, session autosave, IPC host and MCP settings page |

No crate below the app depends on iced.

The MCP SDK is pinned to `rmcp = "=3.12.1"`, which `cargo search rmcp` reports
as the current crates.io release in this workspace. The pin is intentional:
rmcp's macros and transport module paths move between minor versions.

## 3. What was reused

No HTTP, scripting or storage engine was reimplemented.

| Capability | Existing implementation reused by the service |
|---|---|
| Request model and resolution | `rustman_core::domain::model::{Request, Scripts}`, `ResolvedRequest` |
| Variable expansion | `rustman_core::template` through `Request::resolve` |
| Pre-request and test scripts | `rustman_core::script::{prepare, run_tests}` with `rustman_script::Engine` |
| HTTP execution | `rustman_core::run::Runner` over `rustman_http::ReqwestTransport` |
| Workspace mutations | `rustman_core::store::Change` and the existing `WorkspaceStore` ports |
| SQLite and lock | `rustman_store::{open_app_data, DataDirLock, StoreThread, SqliteStore}` |
| Import/export | `rustman_formats::{curl, import, ExportOptions}` |
| Secret rules | `rustman_core::secrets::{is_credential_name, is_secret_value, redact_url, strip_collection_secrets}` |
| Collection tree order | `ImportedCollection::{from_parts, all_requests, all_groups}` and app tree helpers |

`rustman-service` adds orchestration and policy around those primitives. It does
not add another transport or another script interpreter.

## 4. Application service

`Service` is cloneable and owns:

- a SQLite `StoreThread`;
- an in-memory `Workspace` snapshot and monotonic revision;
- runtime settings (global scripts, timeout, TLS, permission mode, network
  policy);
- the HTTP client pool;
- bounded run state and cancellation tokens;
- the last response per request, used by `get_last_response`.

Constructors reflect the ownership rules:

- `Service::open_owned(data_dir)` calls `open_app_data`, requires a writable
  connection, keeps the `DataDirLock`, and loads the workspace. This is the
  headless MCP owner and the owner used by tests.
- `Service::from_store_thread(...)` wraps the GUI's existing `StoreThread`
  without taking another lock or opening another SQLite connection. The GUI's
  window and its in-process IPC handler therefore enqueue through one writer.
- `Service::from_app_data(...)` wraps an existing writable `AppData` for callers
  that already booted the GUI.
- `Service::in_memory(settings)` is used by CLI runs and tests that must not
  touch the app's database.

Every mutation is still a `Vec<Change>` committed through a `StoreThread`.
The service never writes SQLite from the UI thread or from an async request
task.

### 4.1 Shared send pipeline

`Service::send_request`, `send_raw`, runs and diagnostics all reach the same
`send_saved` path:

1. choose the active environment or the explicitly named one;
2. run the global and request pre-request scripts;
3. persist script-mutated environment values (concurrent `run_requests` use
   isolated copies instead of writing a shared whole-object snapshot);
4. resolve `{{variables}}` and check the network policy;
5. execute through `Runner` and `ReqwestTransport`;
6. run the global and request test scripts, including when the transfer failed;
7. append a history entry when requested, with a bounded response snapshot;
8. keep the response for `get_last_response`.

The GUI, MCP, CLI and IPC all use this pipeline. A GUI send passes its draft and
active environment to `Service::send_draft`; the reducer keeps only loading,
tab generations and presentation. Test parity is covered by service tests whose
local HTTP server asserts wire bytes and whose scripts assert the same results
the GUI displays.

For OAuth 1.0, set `auth_type` to `oauth1` and supply an `oauth1` object
with `consumer_key` and `consumer_secret`. The optional `token` and
`token_secret` fields accept existing token credentials. The same object works
when creating or updating a saved request and when sending a raw request. An
update that specifies `oauth1` replaces the entire credential object. All four
fields can reference variables.

For NTLM, set `auth_type` to `ntlm` and supply `ntlm_user`, `ntlm_pass` and
the optional `ntlm_domain`. These fields work with saved request creation,
updates and `send_raw_request`, and accept variables. Default request results
mask the password. NTLM is unavailable with insecure certificate mode,
client-certificate matching or multipart uploads. It bypasses proxy and
connection-pool settings, and it returns redirects instead of replaying the
authenticated request.

Runs report results in original request order via `sequence` and use distinct
terminal states: `completed`, `failed`, `cancelled` and `stopped_on_error`.
`cancel_run` leaves a finished run's state alone. Collection and Group runs are
serial; concurrency is accepted only by `run_requests`.

## 5. Process model

### 5.1 GUI running

```text
MCP host (Codex / Claude Code / Cursor)
        │ STDIO or loopback Streamable HTTP
        ▼
rustman-mcp
        │ local IPC: Unix socket or Windows named pipe
        ▼
Rustman GUI process
  ├─ main StoreThread and UI state
  ├─ IPC handler
  └─ Service::from_store_thread → the same StoreThread
        │
        ▼
data_dir/rustman.db
```

The GUI holds `rustman.lock`. Its service deliberately queues on the GUI's
store thread, so there is exactly one SQLite writer and one ordered queue in
the process. There is never a second writer process or connection.

Before each IPC call the handler refreshes the service snapshot, so it sees
committed GUI writes. After a successful MCP write the handler sends
`ExternalWorkspaceChanged`; the reducer reloads the workspace and replaces the
sidebar's collections, folders, requests and environments while leaving open
tab text alone.

### 5.2 GUI not running

```text
MCP host
   │ STDIO
   ▼
rustman-mcp
   └─ Service::open_owned → DataDirLock + StoreThread + SQLite
```

`rustman-mcp --headless` always takes this path. Without `--headless`, the
resolver first tries IPC, then `open_owned`. If another process holds the lock,
it retries IPC for up to two seconds and otherwise exits with a message telling
the user to restart or quit Rustman. It never falls back to a second writer.

### 5.3 CLI

`rustman-cli run <SOURCE>` reads a collection file or the saved workspace, builds
an in-memory `Service`, imports the collection/requests/environments and sends
each request through the service pipeline. A saved workspace is read through
`open_app_data`, so it is read-only while the GUI owns the directory and cannot
silently become another writer.

## 6. IPC

`rustman-ipc` is a small typed transport, not a second business layer.

- Endpoint: `data_dir/rustman.sock` on Unix; `\\.\pipe\rustman-<hash>` on
  Windows. A data path too long for `sun_path` uses a private hashed directory
  under the temp directory, derived identically by both processes.
- Frames: 4-byte big-endian length plus JSON, with a 16 MiB maximum. Malformed,
  truncated and oversized frames are errors; they are never parsed with
  unchecked indexing or `unwrap`.
- Handshake: protocol version, client name and a token. The server replies with
  its version and revision. Wrong protocol or token is rejected before any
  method is dispatched.
- Token: `data_dir/ipc.token`, created with mode 0600 on Unix, 256 bits from two
  v4 UUIDs, compared in constant time.
- Unix permissions: the socket is 0600 and its parent 0700. Linux additionally
  checks `SO_PEERCRED` and rejects a different UID. Windows uses the per-data-dir
  named pipe plus the same token handshake.
- Methods: the same `rustman_service::rpc` dispatcher used by the headless MCP
  backend. The IPC module owns framing and authentication only.
- Presence: after the token and protocol handshake, the server reports the
  authenticated client name to the GUI and reports its disconnect when the
  connection ends, including error paths.

The GUI's call log stores method names and sequence numbers, not arguments or
tokens. Settings → MCP shows the currently connected client names and per-name
connection counts.

## 7. MCP surface

### 7.1 Tools

There are 72 tools, all discoverable through `tools/list`:

- requests: `list_requests`, `get_request`, `create_request`, `update_request`,
  `delete_request`, `duplicate_request`, `search_requests`, `send_request`,
  `send_raw_request`, `get_last_response`, `capture_response_value`;
- collections and folders: `list_collections`, `get_collection`,
  `create_collection`, `update_collection`, `delete_collection`, `list_groups`,
  `create_group`, `update_group`, `delete_group`, `move_request`;
- environments: `list_environments`, `get_environment`, `create_environment`,
  `update_environment`, `delete_environment`, `activate_environment`,
  `get_environment_variables`, `set_environment_variable`,
  `delete_environment_variable`;
- cookies: `list_cookies`, `set_cookie`, `delete_cookie`, `clear_cookies`;
- runs: `run_collection`, `run_group`, `run_requests`, `run_test`,
  `get_test_results`, `get_run_report`, `cancel_run`, `list_run_history`,
  `get_run_history_detail`, `clear_run_history`, `rerun_failed_run`;
- SSE: `start_sse_stream`, `poll_sse_stream`, `cancel_sse_stream`;
- history: `list_history`, `get_history_detail`, `compare_responses`,
  `clear_history`;
- migration and undo: `preview_import`, `import_apipost`, `list_import_batches`, `rollback_import`;
- bulk requests: `batch_create_requests`, `batch_update_requests`, `batch_move_requests`;
- import/export: `import_curl`, `export_curl`, `import_postman_collection` (collections and standalone environments, with a compatibility report),
  `export_postman_collection`, `import_openapi`, `export_openapi`;
- diagnostics: `compare_environments`, `validate_openapi`, `check_api_schema`,
  `generate_test_cases`, `analyze_response`, `benchmark_request`,
  `run_load_test`.

Pass the exported JSON as a string in `json` to `preview_import`. This read-only call returns counts, duplicate and conflict information, attachment counts and warnings. Send the same arguments to `import_apipost` to write an ApiPost export. Optional `collection_id` appends to an existing collection. Set `skip_duplicates` to true to skip matching requests in the same collection and folder path and identical environments. The default keeps duplicates. A fully skipped import returns a null `batch_id`.

Use `list_import_batches` to find an import's ID and modification flag. `rollback_import` requires write permission, `batch_id` and `confirm: true`. Edited batches cannot be undone. An existing destination collection survives rollback.

Each bulk request tool accepts an `items` array of 1–500 inputs matching the corresponding single request tool. For example, `batch_update_requests` accepts `{"items":[{"id":"request-id","name":"List orders"}]}`. A failed validation rejects the whole batch. Success returns `count` and ordered `ids`. Bulk edits are separate from import history.

Tool inputs use `schemars` generated schemas and serde validation at the service
boundary. Results use `structuredContent`; failures use a stable `{code,
message}` object.

`start_sse_stream` accepts the raw request shape and returns a `stream_id`
immediately. `poll_sse_stream` returns parsed and raw events after a cursor,
plus HTTP status, content type, truncation, Last-Event-ID and terminal state.
`cancel_sse_stream` releases the network connection. Event buffers and the
retained session registry are bounded. Event construction, a single stream,
a single poll response and the combined retained bytes of all sessions have
separate limits. A new stream is rejected explicitly when all 64 retained
session slots are still active. Cancel works while a reconnect is in flight.
Automatic reconnect is disabled by default. A bodyless GET may explicitly
enable one safe Last-Event-ID retry, while POST is rejected. Duplicate event IDs
are suppressed, and a failed second reconnect is terminal. Stream events are
always redacted and cannot request
`include_secrets`.

### 7.2 Resources

Concrete resources:

- `rustman://collections`
- `rustman://environments`
- `rustman://history/recent`

Templates:

- `rustman://collections/{id}`
- `rustman://requests/{id}`
- `rustman://runs/{id}`

Resources go through the same redacted RPC paths as tools. They are JSON with
an explicit MIME type.

### 7.3 Prompts

- `debug_api`
- `test_api`
- `test_collection`
- `compare_environments`
- `analyze_api_response`
- `generate_api_collection`

Each prompt declares its arguments and produces a user message that names the
relevant Rustman tools and the redaction boundary.

### 7.4 Transports

- Default: STDIO. The process writes protocol frames to stdout and all logging
  to stderr.
- `--http`: rmcp Streamable HTTP at `/mcp`. It binds loopback only; a non-loopback
  `--host` is refused. Every request needs `Authorization: Bearer <token>`; the
  token comes from `--token` or the data directory's owner-only `ipc.token`.
  `Host` and `Origin` are validated, and only `http://localhost:*`,
  `http://127.0.0.1:*` and `http://[::1]:*` origins are accepted. Remote use
  still belongs behind a tunnel or an authenticated reverse proxy.
- `--print-config`: prints a client configuration containing the `rustman-mcp`
  path and, when supplied, `--data-dir`.
- `--require-gui`: waits briefly for a running desktop bridge and reports a
  connection error if it is unavailable. It leaves workspace ownership with
  the desktop app. Pair this with `--print-config` for a desktop client.

The GUI's Settings → MCP page copies a desktop-only STDIO configuration and can
start a loopback HTTP child. The local socket and HTTP listener report their own
status, including bind failures. Press Enter to apply a changed HTTP port. The
HTTP listener uses the workspace's `ipc.token` file for bearer authentication.
Reconnect the MCP client after restarting RustmanX.

## 8. Security model

### 8.1 Permission modes

`PermissionMode` is checked inside the service, so MCP and IPC cannot bypass it.

| Mode | Allowed |
|---|---|
| `read_only` | reads only; no writes, sends or runs |
| `read_write` | reads, writes, sends and runs; deletes require `confirm: true`; secrets remain masked |
| `full_access` | everything, including confirmed deletes, explicit `include_secrets: true` reads, and confirmed benchmarks/load tests |

Every secret-bearing read path checks `include_secrets` through
`Service::allow_secrets`, including collection trees, request lists, search,
environment lists/details, history detail, exports and environment comparison.
Write methods return redacted objects so a created or updated credential is not
echoed back. `capture_response_value` extracts a JSON path into an environment
and never returns the value, so a login token can be automated without giving
the model raw credentials.

### 8.2 Redaction

`rustman-service::redact` masks bearer tokens, Basic passwords, API-key values,
JWT secrets, cookie values, credential headers and credential query parameters.
It recurses through JSON bodies, GraphQL variables and form fields, and masks
credential literals in pre-request and test scripts. Response JSON is masked by
field name and credential-looking response headers are masked too. Any
non-JSON response body is withheld from a non-full-access caller because there
is no safe way to identify credentials inside arbitrary text. URL userinfo and
credential query values are redacted. Environment variables explicitly marked
secret in a Postman import are masked, as are literal values for
credential-looking names. Placeholders such as `{{API_TOKEN}}` are preserved
in ordinary credential fields so an agent can still understand the template.

Default output omits secrets; `full_access` plus `include_secrets: true` is
required to reveal them. cURL, Postman and OpenAPI exports default to the same
redacted view.

### 8.3 Network and size controls

- Hard request timeout: 120 seconds; caller timeouts below one second fall back
  to the configured default.
- Decoded body cap: 10 MB in the transport; MCP views default to 256 KiB and cap
  explicit views at 10 MB.
- Batch runs: at most 1000 requests. Collection and Group runs are strictly
  serial; only `run_requests` may use up to 32 concurrent requests, each with
  an isolated environment copy.
- Load tests: at most 1000 requests and 32 concurrent requests, with
  `full_access` and `confirm: true`.
- Benchmarks: at most 100 iterations.
- Response previews and JSON summaries are bounded and cut on UTF-8 boundaries.
- Cloud metadata endpoints are denied before the first request and on every
  redirect, including hostnames resolved to metadata addresses and IPv4-mapped
  IPv6 addresses.
- `NetworkPolicy` can restrict private or public targets and has an explicit
  denied-host list. The same policy object travels with `SendOptions`, so
  redirects are re-checked against the deny list and private/public switches
  instead of only the metadata list. Loopback and private targets are allowed
  by default because Rustman is a local API client; Settings → MCP exposes the
  switches and the denied-host list.
- Protocol schemes other than HTTP and HTTPS are refused.

### 8.4 Logging

The MCP binary has a private stderr logger and never writes ordinary logs to
stdout. Neither the IPC call log nor MCP errors include request URLs with
credentials or complete tokens. Transport errors are reduced to a category and
the deepest cause by `rustman-http`.

## 9. Settings

Settings → MCP contains:

- enable/disable the local MCP endpoint;
- Read only / Read write / Full access;
- Streamable HTTP enable and port;
- private/public network access and the denied-host list;
- runtime status and served-call count;
- connected clients and per-client connection counts;
- recent call method log;
- copyable STDIO client configuration.

MCP settings are stored in `AppSession` with serde defaults. Existing sessions
and golden files remain readable; omitted fields mean MCP enabled, read-write
permission, private/public access allowed and port 7799.

The service settings are synchronized when global scripts, timeout, TLS or
permission changes, so MCP calls observe the same live behavior as the GUI.

## 10. File map

New crates:

- `crates/rustman-service/src/service.rs` — service ownership, workspace and
  settings;
- `crates/rustman-service/src/send.rs` — shared send pipeline;
- `crates/rustman-service/src/run.rs` — bounded background runs;
- `crates/rustman-service/src/rpc.rs` — JSON dispatcher used by IPC and
  headless MCP;
- `crates/rustman-service/src/diagnostics.rs` — diff, schema, analysis,
  benchmark and load tests;
- `crates/rustman-service/src/imports.rs` — cURL/Postman/OpenAPI and export;
- `crates/rustman-service/src/policy.rs` — permissions, metadata deny list and
  redirect guard;
- `crates/rustman-service/src/redact.rs` — output masking;
- `crates/rustman-ipc/src/{protocol,framing,endpoint,auth,server,client}.rs` —
  local transport;
- `crates/rustman-mcp/src/{main,backend,server,schema}.rs` — MCP entry point,
  backend resolution, tools/resources/prompts and input schemas.

GUI and existing crates:

- `src/app/ipc.rs` — GUI endpoint, service settings sync and HTTP child;
- `src/ui/settings/mcp.rs` — MCP settings page;
- `src/app/boot.rs`, `src/app/mod.rs`, `src/app/subscription.rs`,
  `src/app/update/app_msg.rs` — service ownership and external-workspace reload;
- `src/state/session.rs`, `src/app/session.rs`, `src/message.rs` — persisted MCP
  settings and messages;
- `crates/rustman-cli/src/{main,source,report}.rs` — CLI through the service;
- `crates/rustman-core/src/run.rs`, `crates/rustman-http/src/transport.rs` — URL
  guard hook and redirect guard;
- `.github/workflows/{ci-iced,release}.yml` — build, test and package the MCP
  binary on Linux, macOS and Windows.

## 11. Test plan

Automated suites cover:

- service CRUD, duplicate naming, move/cascade rules and JSON dispatch;
- GUI/service send parity: the GUI consumes `Service::send_draft` outcomes for
  scripts, environment changes, test results, history, timeout, cancellation
  and body cap;
- open-owned and shared-store-thread behavior, plus refusal of a second writer
  process;
- IPC round trip, wrong token, wrong protocol, oversized frame and closed peer;
- 72-tool discovery, representative tool calls, resources, prompts and
  structured errors via an in-memory rmcp client;
- secret checks on every read path, JSON/body/script/response redaction,
  metadata blocking and permission modes;
- response capture into an environment without returning the value;
- history response snapshots and `body_equal: null` for legacy entries;
- generated test scripts actually executed by `rustman-script`;
- serial Collection/Group runs, ordered run results, terminal statuses and
  load-test confirmation;
- Streamable HTTP bearer authentication and Origin rejection;
- cURL/Postman/OpenAPI round trips, schema check, response comparison,
  benchmark and bounded load test;
- session golden compatibility with the new MCP fields;
- CLI end-to-end tests against a local HTTP server.

Commands:

```bash
cargo test --workspace --all-targets
cargo test --workspace --all-targets --no-default-features
cargo clippy -p rustman-service -p rustman-ipc -p rustman-mcp -p rustman-cli --all-targets -- -D warnings
```

The golden suite must pass untouched. This change adds a `response_json` column
to history through a schema migration; the pre-migration `db_schema` and
`db_rows` goldens were preserved under `tests/fixtures/golden/legacy/`.

## 12. Verification record (2026-12-09)

Live client checks:

- **Codex CLI 0.174.0-alpha.17** connected over STDIO to a scratch headless
  workspace, called `create_collection` and `list_collections`, and both tool
  results were returned by the real MCP server.
- **Claude Code 2.1.292** connected over STDIO to a separate scratch workspace,
  called `create_collection` and `list_collections`, and both tool results were
  returned by the real MCP server.
- A fresh headless process reopened the same scratch workspace and still saw
  the Codex-created collection. A second headless process was refused with
  `Rustman is already open in another window`, without creating a second
  SQLite writer.

Automated evidence:

| Acceptance item | Evidence |
|---|---|
| Tools and schemas | `all_tools_are_discoverable_with_schemas` checks all 58 names, input schemas, boolean `confirm` fields and destructive required lists |
| Resources and prompts | `resources_and_prompts_are_advertised` reads resources and gets a prompt |
| GUI/MCP one workspace | `the_gui_and_mcp_share_one_writer_and_one_workspace` creates from each side and reads from the other |
| GUI open: no second writer | `a_second_writer_is_refused` and the shared-writer test both refuse another owner |
| Headless | live Codex, Claude and persistence checks above |
| Variable replacement and scripts | `scripts_run_the_way_the_gui_runs_them` checks `set_env`, `set_body`, `{{variable}}` on the wire, test scripts, history and saved environment changes |
| cURL | `curl_round_trips_through_a_saved_request` |
| Timeout | `a_request_times_out_at_the_configured_limit` sends to a non-answering local listener and checks the 1-second timeout result |
| Cancellation | `cancellation_stops_the_request` and `a_run_can_be_cancelled` |
| Secrets | `secret_flags_are_checked_on_every_rpc_read_path`, `response_secrets_stay_out_of_read_write_results`, `plain_text_responses_need_full_access`, `json_bodies_and_variables_are_masked_recursively` and `capture_response_value` |
| Environment selection | `a_raw_request_uses_the_environment_it_names` proves `send_raw_request` honors `environment_id` |
| Metadata and network controls | policy and service tests cover metadata IPs, host names, redirects under denied/private rules and private/public switches |
| Run semantics | `collection_runs_are_serial_and_report_their_status`, `stop_on_error_has_its_own_status` and the completed-run cancel assertion |
| History diff | `history_keeps_response_snapshots_for_diffing` checks differing snapshots and `body_equal: null` when a side has no snapshot |
| Generated tests | `generated_tests_are_valid_scripts` checks engine-valid syntax and a real zero-failure run |
| Load-test permission | `load_tests_need_full_access_and_confirmation` |
| HTTP security | `http_requires_a_bearer_token`, `http_rejects_a_cross_origin_request` and `http_allows_a_loopback_origin` |
| macOS build and distribution | local universal build, Developer ID signature, notarization and stapling; release `v0.5.0-fork.20261209` |
| Linux and Windows builds | GitHub Actions release run 48120781351: Linux x86_64/aarch64 and Windows x86_64/aarch64 passed |

Still environment-specific:

- The Windows named-pipe runtime path was compiled in CI but not exercised on a
  Windows machine. The Unix socket path has local and IPC tests.
- The GUI data path is covered by the real shared `StoreThread` service test;
  a live Rustman window was not opened against a scratch workspace.
- Cursor and installation from the published DMG were not exercised.
