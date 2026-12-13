# ADR: JavaScript runtime for Postman compatibility

**Status:** implemented for the Postman compatibility MVP. Process-level FFI
crash isolation remains a release-hardening item.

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
script syntax. The layer must run off the UI thread in a dedicated worker with a
fixed heap, stack, instruction/time budget, bounded console output and no host
globals beyond a typed `pm` API. `pm.sendRequest` will return a real Promise
backed by the shared service transport, inherit the same variable context, and
inherit its cancellation and credential-redaction rules. Timers and reconnect
callbacks must be driven explicitly rather than exposed as unrestricted browser
globals.

Implemented evidence includes hostile loop, memory, recursion, source-size,
Promise-deadlock and console bounds. `pm.sendRequest` now returns a real
Promise through the shared service send path, including inherited variables,
authentication, TLS, proxy, cookies, timeout and cancellation, without recursive
script execution. Collection and Global writes flow back to the workspace.
Cookie Jar reads and writes are URL-scoped, support callbacks and Promises,
and report Cookie values as redactions before script logs leave the runtime.

The worker runs on a dedicated blocking thread with QuickJS memory, stack,
interrupt and wall-clock limits. QuickJS exceptions and Rust task failures are
reported to the application. A native FFI abort or segmentation fault would
still affect the process, so the remaining hardening work is a separate worker
process with an authenticated framed protocol. That requirement must stay
visible in the feature matrix until implemented and measured in release builds.
