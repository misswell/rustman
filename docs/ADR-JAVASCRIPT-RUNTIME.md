# ADR: JavaScript runtime for Postman compatibility

**Status:** implemented for the Postman compatibility MVP, including a
disposable process-level QuickJS helper.

The native script engine remains the default for locally authored scripts.
Imported Postman JavaScript now runs through an explicit, bounded compatibility
host.

A disposable release-mode test on 2026-12-13 compared `boa_engine 0.22.0` with
`rquickjs 0.15.0` on macOS arm64 with Rust 1.95. Both test binaries created a
context, evaluated a native `Promise.resolve(...).then(...)` chain and read the
fulfilled value. The measurements cover only these minimal binaries and are not
estimates for a full Rustman build.

| Measure | Boa | rquickjs / QuickJS |
| --- | ---: | ---: |
| Release binary | 12,237,456 bytes | 1,575,104 bytes |
| Maximum resident set | 7,143,424 bytes | 6,438,912 bytes |
| Full dependency build | about 35.6 s | about 21.8 s |
| Toolchain | pure Rust | bundled C implementation plus Rust FFI |

Boa supplies Promise microtasks and loop, recursion, stack and execution
limits, but no native memory ceiling in the evaluated version. Host
asynchronous work needs a custom job executor. QuickJS supplies memory limits,
an interrupt callback, microtasks plus Rust-future interop, and its much smaller
standalone binary fits a desktop release. Its vendored C code and FFI add
platform build and audit cost, while Rustman's own crates can retain
`unsafe_code = forbid`.

**Decision:** use a short-lived QuickJS context as the implementation candidate
for the Postman compatibility layer. It does not replace the native Rustman
script syntax. The layer runs off the UI thread with a fixed heap, stack, source,
CPU and console budget and no host globals beyond a typed `pm` API.

Implemented evidence includes hostile loop, memory, recursion, source-size,
Promise-deadlock and console bounds. `pm.sendRequest` returns a real Promise
through the shared service send path. It receives the effective variables at
the instant of the call, uses URL-matched native cookies, follows the resolved
request network timeout, and forwards cancellation to both JavaScript and the
network request. JavaScript CPU time excludes the host network wait, with a
10-minute hard wall cap against a host that never settles.

The nested request never inherits the parent request or Collection
authentication. A script must attach explicit credentials such as an
`Authorization` header. Collection authentication remains active for the outer
request, but a malicious Collection script cannot forward it to a subrequest on
the same origin, another host, port or scheme.

Runner sends pass the real one-based iteration to `pm.info.iteration`; manual
sends pass 0. For serial runs, Collection and Global writes flow back to the
workspace. Concurrent runs isolate Environment copies and do not persist
Environment, Collection or Global script writes, so an old worker snapshot
cannot overwrite another worker's values.

Cookie Jar reads and writes are URL-scoped, support callbacks and Promises,
and report Cookie values as redactions before script logs leave the runtime.
The parent now distinguishes inserted, replaced and expired native Store
actions and propagates Cookie Store errors, so a rejected or missing write
cannot resolve as a successful JavaScript operation.

The current worker is a separate, short-lived helper process with QuickJS
memory, stack, interrupt and CPU limits. QuickJS exceptions and Rust task
failures are reported to the parent. A native FFI abort or segmentation fault
ends only the helper. The parent treats the current script as failed and never
replays it, then starts a fresh helper for the next script.

## Implemented worker-process isolation

The release-hardening design is a separate, on-demand helper process that embeds
QuickJS. The app keeps all network, credential, Cookie, store and workspace
capabilities. It starts the helper only when imported JavaScript is about to
run and reuses it until an idle timeout.

The first implementation uses private stdin/stdout pipes inherited only by the
child. Each frame is one newline-delimited JSON envelope with a protocol version
and tagged message kind. Parent frames carry a bounded `ScriptInput`, source and
CPU timeout or typed host responses. Child frames carry typed `pm.sendRequest`
calls or the bounded `ScriptOutput`/error. Frames above 16 MiB, empty frames,
invalid JSON and unsupported versions fail closed. The Rustman app, CLI and MCP
executables can all become the helper through the hidden
`--rustman-postman-worker` mode. A package-local
`rustman-postman-worker` binary is also used by integration tests and tooling.

`pm.sendRequest` is not a generic network primitive in the child. The child
sends a typed host-call frame and waits. The parent enforces authentication
separation, live variables, proxy/TLS settings, request timeout and cancellation,
then returns a bounded response view. Cookie and store writes remain parent
transactions. The child cannot read arbitrary files, environment variables,
credentials or workspace data.

CPU and source limits stay inside QuickJS. The parent independently enforces a
10-minute hard wall limit, bounded frame and output sizes, and one active script
per child. On timeout or cancel it kills the child and waits briefly for exit.
The helper has no generic network, file, process or credential API and stderr is
discarded. Unix rlimit and Windows Job Object hardening remain platform
packaging follow-ups; the process boundary already contains a native QuickJS
abort instead of taking down Rustman.

If the helper exits, crashes or violates the protocol before committing a result,
the parent marks the current script failed and discards it. It never retries a
script automatically because `pm.sendRequest`, Cookie changes and Collection or
Global writes can have side effects. A later script starts a fresh helper at the
next on-demand boundary. Logs and errors are bounded and redacted before leaving
the parent.

Automated tests cover a basic script, real `pm.sendRequest`, CPU timeout,
immediate parent cancellation, helper crash recovery, malformed/empty/oversized
frames and an unsupported protocol version. Cross-platform release execution and
rlimit/Job Object resource profiles remain required before the runtime can be
marked fully verified on all three operating systems.
