# ADR: JavaScript runtime for Postman compatibility

**Status:** technical validation complete, implementation not started.

The native script engine remains the default. Imported Postman JavaScript is
still inert until the sandbox, host API and release cost are accepted.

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

Acceptance before shipping requires an upstream audit of the pinned
`rquickjs-sys` source, hostile-script tests, real async `pm.sendRequest` and
variable tests, deterministic timeout and memory-exhaustion tests, release-size
comparison, and an explicit fallback when the native sandbox cannot guarantee
failure containment. A context panic cannot be tolerated because release builds
abort the process.
