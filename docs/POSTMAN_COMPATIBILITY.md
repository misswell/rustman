# Postman migration

Choose **Import → From a file** to import a Postman v2.0 or v2.1 collection or a standalone Postman environment JSON file. The import report shows counts, preserved scripts and examples, file fields that need a local attachment, and compatibility warnings. The report uses the counts from the source file. The desktop status also shows how many environments were added.

For the CLI, pass the collection and an optional standalone environment file:

```sh
rustman-cli run api.postman_collection.json --env-file staging.postman_environment.json
```

`--var` overrides the selected environment. Its values override imported collection defaults. `--env` selects a saved environment and is mutually exclusive with `--env-file`. Import reports go to stderr, including when stdout carries `--json` results. The existing MCP tool `import_postman_collection` also accepts either document and returns the same report with its saved-object counts.

## Preserved data

- Collection, folder and request events stay at their original Postman metadata. During a send, enabled events run through the sandboxed QuickJS host in Postman order: Collection pre-request, root-to-leaf Folder pre-request, Request pre-request, then Request test, leaf-to-root Folder test and Collection test. Events marked `disabled`, including disabled scripts, are retained for export and never executed.
- Request descriptions, saved response examples, external metadata and original values for URL path variables, disabled rows, binary-file references and file references survive local save and reopen. Header, query, form-data and URL-encoded rows have stable local IDs. Their unknown extension fields and multipart file-source arrays are linked to those IDs in a private sidecar, so reordering, insertion, deletion, duplicate keys and value edits do not shift metadata between rows. Postman export reuses the exact original field while its editable value and order still match. Older saves without the sidecar use deterministic content matching, with duplicate rows consumed in original occurrence order.
- Collection and folder auth are applied from the current collection tree when a request is sent. A private export retains the inheritance structure where it still matches the saved request. Unsupported auth and methods retain the original Postman data for export and produce a warning about the send behavior.
- Postman collection variables stay in the collection's preserved document and resolve from Collection scope. A collection import does not create or activate a same-named Environment. Standalone environment files remain a separate import and resolve from Environment scope.

## Export and sharing

Use **Include secrets** only for a private handoff or backup that needs the original Postman metadata. Scripts, examples, descriptions, variable values and original request fields can contain credentials. Default exports and Git working trees leave this data in the local workspace. MCP can include it only in full-access mode with `include_secrets: true`.

The SQLite migration adds optional metadata for collections, folders and environment secrets. Existing data opens with its original contents. Builds that recognize an older schema version open a migrated workspace read-only.

## JavaScript execution

The runtime is created on demand in a disposable helper process for each event, with a 32 MiB heap, 512 KiB stack, a 2-second JavaScript CPU deadline, a separate request-configured network timeout and a 256 KiB source cap. The CPU deadline pauses while a host subrequest is waiting, with a 10-minute hard wall cap if the host never settles. The helper has no file, process, module, `fetch`, `require` or ambient network API; typed IPC exposes only script input/output and `pm.sendRequest`. Frames are versioned, newline-delimited JSON capped at 16 MiB. A script exception becomes a visible script error and does not abort the application. Promise and `async`/`await` work when the work settles through JavaScript microtasks.

Supported APIs include `pm.environment`, `pm.collectionVariables`, `pm.globals`, `pm.variables`, `pm.iterationData`, `pm.request`, `pm.response`, `pm.info`, `pm.cookies`, `pm.cookies.jar()`, `pm.sendRequest`, `pm.test`, common `pm.expect` assertions and a bounded `console`. `pm.response` exposes status, code, headers, text and JSON. Both synchronous and Promise-returning `pm.test` callbacks are awaited.

`pm.sendRequest` returns a real Promise and resolves with a Postman response view. Nested sends capture the effective variable map at the instant of the call, then use Rustman's existing variable resolver, TLS, proxy, request timeout, cancellation and native Cookie Jar. They do not inherit the parent request or Collection authentication, even on the same origin. A script can send explicit credentials by adding its own `Authorization` header. They do not run user pre-request or test scripts recursively and do not create history rows. If the host service is absent, the Promise rejects explicitly.

Collection and Global writes are applied to the live workspace for serial runs so later requests and iterations see them. Collection writes are stored in the collection's preserved Postman variable metadata and carry secret classification. Environment writes use the existing environment persistence path. When a run explicitly uses concurrency greater than one, each task gets an isolated Environment snapshot and Environment, Collection and Global writes remain task-local. Rustman does not merge stale concurrent snapshots into shared state.

`pm.cookies` receives only the cookies selected by the native store for the actual current request URL, including domain, path, expiry and Secure checks. Rustman applies Secure as HTTPS-only, including loopback hosts. `pm.sendRequest` lets the shared native Cookie Jar attach cookies for the nested URL and no longer computes a second JavaScript Cookie header.

`pm.cookies.jar()` supports `get`, `getAll`, `set`, `unset` and `clear` with either callbacks or returned Promises. URL domain and path matching are applied before a cookie is returned or removed. Returned Cookie objects include domain, path, Secure, HttpOnly, host-only, session, SameSite, raw expiry and parsed `expirationDate` state. Jar writes carry Secure, HttpOnly, host-only or Domain scope, Path, expiry and session lifetime, and SameSite into the same encrypted Cookie Jar used by GUI, CLI and MCP sends. Secure creation requires an HTTPS URL, HTTP clear cannot remove an HTTPS-only Secure cookie, and host-only, path and name identity checks use the native store. Cookie values present in the jar, including values set by the script, are masked from script logs and test names.

`pm.info.iteration` is 1-based for Runner work and 0 for a manual send. Runner keeps its actual iteration when multiple iterations use the same request.

## Current execution limits

- Chai support covers common equality/deep equality, property/nested/own property, inclusion, length, numeric comparisons, type, regex, keys, members, one-of, predicate, throw, negation and response status/header/body assertions. Unsupported assertion properties fail explicitly as a compatibility gap rather than being skipped.
- `pm.cookies` supports value operations for the current resolved request origin. `pm.cookies.jar().set` accepts optional creation settings for Path, Domain and host-only scope, Secure, HttpOnly, expiry or session lifetime and SameSite. Calls that provide contradictory settings, such as a persistent cookie without an expiry, fail explicitly.
- QuickJS runs in a bounded, disposable helper process. Cancellation terminates the helper immediately, CPU/resource failures return a script error, and a native QuickJS crash cannot terminate the Rustman parent. A crashed or timed-out script is never replayed because it may have proposed Cookie, Collection, Global or request effects. The next event starts a fresh helper. Protocol, crash and recovery details are recorded in [ADR-JAVASCRIPT-RUNTIME.md](ADR-JAVASCRIPT-RUNTIME.md).
- Digest imports the username and password and uses the server’s challenge to select the algorithm and nonce. The import report identifies extra Postman Digest settings. Unsupported authentication types and HTTP methods also appear in the report.
- NTLM imports the username, password and domain, survives native storage and exports back as Postman `ntlm` auth. Default exports omit the literal password.
- Raw `xml` and `html` body languages survive import and export instead of being collapsed into plain text. They keep their editor syntax and implied request Content-Type.
- Imported `form-data` and standard Postman binary-file fields contain paths only. Select the local file in the body editor before sending. A field with multiple source paths preserves the array for export and exposes its first path to the current editor.
- Collection variables are read from the preserved original document at Collection scope. Environment values override matching names, missing Environment names fall back to Collection, and disabled or `type: secret` rows retain their Postman semantics.

Rustman does not claim full Postman compatibility. The limitations above remain open and are tracked in [FEATURE_MATRIX.md](FEATURE_MATRIX.md).

Regression coverage includes the nested [migration fixture](../tests/fixtures/postman/migration.postman_collection.json), the independent environment fixture, local CLI wire tests, SQLite reopen, and replica-safe Git and MCP redaction checks. The [Postman collection reference](https://learning.postman.com/api-docs/api-reference/collections/create-collection) describes the source format.
