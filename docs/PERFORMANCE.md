# Performance baseline and regression gates

Measurements are acceptance evidence, not product guarantees. Compare the same
machine, profile, feature set and fixture before and after a dependency or hot
path change.

## Current baseline

Captured 2026-12-13 on macOS arm64 with Rust 1.95. The test profile used
`CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_PROFILE_DEV_DEBUG=0` and
`CARGO_INCREMENTAL=0`. Startup and frame figures omit the native window and
GPU. They exercise icon decode, the iced executor, SQLite load, editor creation,
view, layout and CPU drawing.

The baseline uses a new ignored benchmark fixture, not the user's live data:

```sh
benchdir=$(mktemp -d /tmp/rustman-bench-data.XXXXXX)
RM_BENCH_DATA="$benchdir" cargo +1.95 test -p rustman --bin rustman \
  bench_startup -- --ignored --nocapture
RM_BENCH_DATA="$benchdir" cargo +1.95 test -p rustman --bin rustman \
  bench_everyday -- --ignored --nocapture
```

| Scenario | Baseline |
| --- | ---: |
| Empty profile, process stages to first frame | 209.72 ms |
| 50 tabs, 2,000 requests, process stages to first frame | 162.01 ms |
| Empty profile, SQLite open + migrations | 1.67 ms |
| 50-tab session autosave, including a 5 MiB body | 1.97 ms |
| Postman import, 2,000 requests / 546,569 bytes, parse | 51.15 ms |
| Postman import, update and display | 24.92 ms |
| 10 MiB response, parse and viewer preparation | 525.75 ms |
| 10 MiB response, `user-99999` whole-body search | 81.38 ms |
| macOS universal DMG, Beta 16 | 43,471,860 bytes |
| Beta 16 DMG SHA-256 | `555775e83cb0abab7c59205192f65cc2e04767c005b2c6916b84915955b9792a` |

The Phase 2.1 release build captured on 2026-12-14 used the hardened QuickJS,
Cookie Vault, Runner and SSE implementation. It was a stripped, LTO macOS arm64
build, so these figures establish the local binary cost without claiming a
universal-binary size:

| Final release artefact or process | Measurement |
| --- | ---: |
| Desktop `rustman` binary | 28,408,240 bytes |
| `rustman-cli` binary | 9,116,480 bytes |
| `rustman-mcp` binary | 14,244,736 bytes |
| Empty-profile desktop process, retained from the previous Phase 2 baseline because the AgentSpace worker was unavailable for a fresh six-second run | 107,872,256 bytes |
| `rustman-cli --help`, cold-start peak RSS | 6,389,760 bytes |

The Phase 2.2 release build captured later on 2026-12-14 added the process-level
JavaScript helper, SQLite Run Ledger and WebSocket session controls. A combined
`rustman`/CLI/MCP release build, including the current dependency graph, took
240.41 seconds on the same arm64 machine:

| Final release artefact or process | Measurement |
| --- | ---: |
| Desktop `rustman` binary | 29,070,016 bytes |
| `rustman-cli` binary | 9,531,888 bytes |
| `rustman-mcp` binary | 14,974,208 bytes |
| `rustman-cli --help`, cold-start peak RSS | 6,356,992 bytes |
| Helper-process frame limit | 16 MiB |
| Durable Run Ledger retention | 100 runs |

The Phase 2.1.2 release build added typed Cookie Store outcomes and a
230,741-byte embedded Public Suffix List. On the same macOS arm64 release
profile it measured:

| Final release artefact or process | Measurement |
| --- | ---: |
| Desktop `rustman` binary | 29,350,832 bytes |
| `rustman-cli` binary | 9,779,472 bytes |
| `rustman-mcp` binary | 15,221,840 bytes |
| `rustman-cli --help`, cold-start peak RSS | 6,340,608 bytes |

The Public Suffix List is parsed once per process and cloned into each shared
Cookie Store. It stays out of normal request paths until a Cookie is inserted.

The desktop idle process retains the previous measured 107,872,256-byte
baseline because the AgentSpace worker was unavailable for a fresh six-second
run. QuickJS and its helper remain absent from an idle workspace; the helper is
spawned only when an imported Postman event runs.

The desktop figure includes wgpu/window/font initialisation. QuickJS is absent
from an idle workspace because the service creates no interpreter until an
imported Postman event is dispatched.

The 5 MiB request-body editor remains expensive: opening or switching to it
measured about 840–887 ms of CPU draw, and formatting it measured 2,849 ms on
the following frame. Treat this as a known baseline defect and do not allow a
large increase while changing editor or response code.

## Memory bounds

- The ordinary response preview stops just past the configured cap, 10 MiB by
  default. Send and save streams the full response to disk while retaining only
  the bounded preview in memory.
- Multipart and Raw Binary uploads read 64 KiB at a time. Progress callbacks
  report selected-file bytes, and cancellation is checked between chunks.
- SSE network consumption is independent of the ordinary response preview.
  The parser caps the pending line at 256 KiB and divides a 1 MiB event
  construction budget between raw text and all parsed fields before dispatch.
  Each retained event also carries a 256-byte structural allowance. The app
  retains at most 4,096 events and 8 MiB per stream, builds at most 200 recent
  widgets and displays raw text in a 256 KiB page. A poll response is capped at
  4 MiB. The registry retains at most 64 streams, limits the combined retained
  event bytes to 64 MiB, removes finished sessions to make room, and rejects a
  new stream if all slots are still active. The theoretical live construction
  ceiling for 64 sessions is about 80 MiB before allocator slack and other
  process memory: 64 MiB of event content plus 16 MiB of line buffers. The network
  stream continues after either event cache stops accepting events.
- MCP sends compare the encrypted Cookie jar before and after the complete
  exchange. An unchanged jar performs no SQLite write. A changed jar writes one
  secure envelope, including changes from redirects and authentication retries.
  Read-only workspaces keep the in-memory jar and return a non-fatal warning.
- One disposable QuickJS helper process is created only when an imported
  Postman event runs. Each call has a 32 MiB heap, 512 KiB stack, 256 KiB
  source, two-second JavaScript CPU deadline, a separate request-configured
  network deadline and at most 256 console rows of 64 KiB each. Parent/child
  messages use one 16 MiB frame ceiling and a ten-minute hard wall limit. Serial
  Collection and Global writes involve one store write and are not kept in an
  idle workspace. Concurrent runs keep those writes local.
- History stores at most 10 MiB of a response body and omits larger request
  bodies or form files.
- The Run Ledger keeps at most 100 compact run states. Response bodies remain in
  normal History and are referenced by id, so the ledger does not duplicate
  them.

## Automated regression gate

CI runs the ignored `bench_regression_gate` target on Linux x86_64. It uses
deliberately generous five-second and fifteen-second ceilings for the
2,000-request Postman parse and 10 MiB JSON preparation. These ceilings catch
order-of-magnitude regressions on shared runners without treating cross-machine
milliseconds as equivalent. The local measurements and procedures below remain
the source of detailed comparison data.

The P1 acceptance run on 2026-12-13 measured 68.40 ms for the 2,000-request
Postman parse and 714.92 ms for 10 MiB JSON preparation. The preceding local
gate measured 69.76 ms and 726.36 ms. These changes are within normal run-to-run
variation and do not claim a performance improvement.

## Regression procedure

1. Run the two benchmark commands in a fresh data directory before changing a
   parser, resolver, transport, dependency tree or editor hot path.
2. Run the same commands again on the final build. Keep the raw benchmark logs
   with the commit or release verification record.
3. Build release binaries and compare file sizes. A new heavy dependency needs
   a measured binary-size and steady-memory comparison before merge.
4. Exercise streaming upload and download with a file larger than available
   RAM. Peak resident memory must follow the configured preview and chunk caps,
   not the file size.
5. Initialize JavaScript and other optional engines lazily. An idle workspace
   must not create an interpreter context.

The JavaScript runtime comparison and its measured limits are in
[ADR-JAVASCRIPT-RUNTIME.md](ADR-JAVASCRIPT-RUNTIME.md).
