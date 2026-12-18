# AGENTS.md — Rustman

Native API client in Rust + [iced](https://iced.rs). No webview, no JS runtime, no account,
no telemetry. Local fork: `origin` = `misswell/rustman`, `upstream` = `rust-man-org/rustman`,
default branch `master`. Version lives once in `Cargo.toml` `[workspace.package] version`.

`docs/DEVELOPMENT.md` is the architecture document of record (workspace layout, update loop,
persistence, testing, release profile). Read it before changing anything structural; this file
is the short operational layer on top of it.

## Commands

```bash
cargo run                                   # app (debug)
cargo build --release                       # target/release/rustman
cargo build --release -p rustman-cli        # target/release/rustman-cli

cargo test --workspace --all-targets                       # full suite
cargo test --workspace --all-targets --no-default-features  # distro feature set (CI runs both)
cargo test -p rustman-http --test wire                      # one suite
cargo test golden -- --nocapture                            # app golden format tests

cargo fmt --check -p rustman-core -p rustman-formats ...    # lib crates only, see lints below
cargo clippy -p rustman-core --all-targets -- -D warnings
```

Platform prerequisites: Rust ≥ 1.88 (edition 2024, let chains); CI pins 1.95.0. A C compiler
and CMake are required because `git2` vendors libgit2 + OpenSSL and `rusqlite` vendors SQLite.
Linux also needs `libxkbcommon-dev libxkbcommon-x11-dev libxi-dev libx11-dev libxcb1-dev
libxcb-xkb-dev libdbus-1-dev pkg-config cmake build-essential`.

`--no-default-features` compiles out the whole self-updater (`self-update` feature). Distro
packages build that way so nothing in the binary can overwrite a package-owned file.

## Lints

Library crates opt into `[lints] workspace = true`: `unsafe_code = forbid`, `unreachable_pub`
warn, plus the curated pedantic set in root `[workspace.lints.clippy]` and `clippy.toml`.
The app package does **not** opt in yet; CI runs workspace-wide fmt/clippy as
`continue-on-error` information only. Match the lib-crate bar in new code regardless.

## Layout

- `src/` — the app (~150 files, five concerns): `app/` (reducer, boot, session, store, request_ops,
  scripting, subscription, `update/` per-message handlers), `state/` (mutable runtime state),
  `services/` (re-exports of the crates + `format`, `files`, `spreadsheet`), `ui/` (views only),
  `jobs/` (per-tab generation + cancellation slots), `consts.rs` (size budgets, each documenting
  what breaks if it grows).
- `crates/` — no crate depends on iced. `rustman-core` (domain model, templating, ports: no I/O)
  and `rustman-update` sit at the bottom; `formats`, `http`, `script`, `store`, `git` depend on
  core; only the app and `rustman-cli` combine several. `rustman-testkit` is dev-only.
- `tests/fixtures/golden/` — pinned on-disk and export formats; `legacy/` holds hand-written
  older-build files that must keep loading (read-only).
- Two dependencies live in separate `rust-man-org` repos, pinned by tag in `Cargo.toml`:
  `iced-code-editor` via `[patch.crates-io]` (`v0.3.13`) and `rustman-engine` (`v0.1.1`).
  `cargo update` never bumps them; a tag bump here is the only thing that moves a build.
  For local work use the documented path overrides; never commit sibling path deps.

## Hard rules

1. **`panic = "abort"` in release.** There is no per-task isolation — a panic kills the process.
   No `.unwrap()` on user data, no indexing that can go out of bounds; fallible paths return
   errors. Parsers are fuzzed for panics for exactly this reason.
2. **The reducer owns state; views never mutate it.** `ui/` reads `AppState` and emits `Message`.
   State changes happen in `src/app/update/*`. One `update(&mut AppState, Message) -> Task<Message>`.
3. **No side effects inline in the reducer.** Send requests, WebSockets, git and update downloads
   go out as `Task::perform(...)` and come back as a new message. SQLite writes go to the
   `StoreThread`; the UI thread must never wait on the database.
4. **Jobs are superseded, not raced.** `JobManager::start` cancels the slot's previous token and
   bumps the generation; a result whose generation no longer matches is dropped. Preserve that
   pattern for any new async work — it is how "Send twice" and stale git/import results behave.
5. **SQLite is the source of truth**; the git store is a version layer on top of it. The session
   blob is snapshotted on the UI thread but serialized/written on the store thread 1.5 s
   (`session::AUTOSAVE_PAUSE`) after the last change, and flushed by `save_before_exit`. Only
   one process may write a data directory (`dirs::data_dir()/rustman`, `--data-dir` for the CLI);
   others open read-only and must say so.
6. **Secrets never reach git or exports.** Files written by `rustman-git` pass through
   `rustman_core::secrets::strip_collection_secrets`; reading back runs `vcs::keep_local_secrets`
   so a blank from git never replaces a local value. Export has `ExportOptions::include_secrets`,
   off by default. Query params are not touched.
7. **Everything on disk is written atomically**, and an unreadable file is never overwritten,
   deleted or treated as a removed collection.
8. **Never bless a golden to make a refactor pass.** On an intended format change: copy the
   changed golden to `legacy/<name>_<yyyy_mm>.json`, run `RUSTMAN_BLESS=1 cargo test` (refused
   when `CI` is set), rerun without it, and review the `tests/fixtures/golden/` diff.
9. **Big bodies never hit the UI whole.** `ReqwestTransport` streams and decodes, stopping just
   past `SendOptions::body_limit` (10 MB) of decoded bytes; pretty-printing and spreadsheet
   previews happen off the async runtime; the viewer pages through the body.
10. **Errors carry the cause, not the URL.** reqwest's top-level message echoes the request URL
    (which can hold a secret) and hides the real failure; `rustman-http::SendError` prints a short
    category plus the deepest source. Keep user-facing error text user-facing.

## Conventions

- Errors are typed `thiserror` enums inside crates; at the boundary the ports report
  `TransportError` / `ScriptError` / `StoreError`, and the older free functions `Result<_, String>`
  with text worded for the user.
- Comments explain *why*, usually the failure mode being prevented (freezes, data loss, panics).
  Keep that style; a comment that restates the code is noise.
- Size caps live in `src/consts.rs` or in the owning crate with their rationale attached.
- `docs/DEVELOPMENT.md` and `readme.md` describe shipped behavior — update them when a feature's
  user-visible contract changes.

## Gotchas

- CI (`.github/workflows/ci-iced.yml`) only runs on pushes/PRs touching `src/`, `crates/`,
  `tests/`, `build.rs`, `Cargo.toml`, `Cargo.lock`, `clippy.toml` or the workflow itself, and
  only for branch `master`.
- `build.rs` embeds `public/icon.ico` as a Win32 resource on Windows; a missing resource
  compiler warns instead of failing the build.
- `dsh`/`cargo` builds here fetch two git dependencies on first build; no submodules.

## Daily upstream sync and release

`scripts/daily-upstream-sync.sh` merges `upstream/master` into this fork's `master` and cuts a
release; a scheduled task runs it every day at 09:00 Asia/Shanghai. It no-ops when upstream has
not moved, fast-forwards when the fork has no local commits, aborts on conflict (exit 3), and
tags either `v<version>` (only when upstream itself has that tag on an ancestor commit) or
`v<version>-fork.<YYYYMMDD>`, which triggers `.github/workflows/release.yml`. It then waits for
that run and verifies the release assets. `--dry-run` does the merge and tag math locally and
rolls back. Do not force-push, and the script itself never auto-resolves an upstream merge
conflict: it aborts (exit 3) and the daily automation hands the conflict to an agent, which
resolves it semantically (keeping fork customizations and absorbing upstream changes), passes the
full local preflight, commits the merge and finishes with `--resume`; if it cannot resolve
cleanly it aborts the merge and reports instead of pushing.

## macOS signing and notarization (this project)

Project-specific release state lives here, per the global rule that a project keeps its own
scripts, profiles and secret names.

- Local flow: `scripts/release-macos.sh` → `dist/macos/` (`RustmanX.app`, dmg, app tarball, CLI
  tarball, MCP tarball, `SHA256SUMS-macos`). Identity: `Developer ID Application: Guofeng Liu
  (U8U443D7ZL)`. `docs/RELEASING.md` documents it.
- Notary credentials verified live on this machine (2026-12-10, `notarytool history`):
  `agentspace-notary`, `idealightrun-notary`, `octoshrink-notary`. `rustman-notary` is not
  stored. A profile name alone is not proof; re-run the check before using one.
- Release `v0.5.1-fork.20261209.3` shipped `flags=0x2(adhoc)` assets that Gatekeeper rejects,
  because the repository had no secrets then. Its four macOS assets were rebuilt locally and
  replaced (`RustmanX-macos-universal.dmg` sha256
  `f07d5a6715c03e6b829a8b6b4feca0fb3a1c30f4ea07aa3469780949d25efda6`); `SHA256SUMS` was updated
  with them.
- The `misswell/rustman` Actions workflow uses six configured secrets for Developer ID signing
  and Apple ID notarization. `APPLE_CERTIFICATE_P12` (base64 `.p12` with the private key),
  `APPLE_CERTIFICATE_PASSWORD`, `APPLE_DEVELOPER_ID`, `APPLE_TEAM_ID`, and `APPLE_ID` were set
  with `~/.codex/skills/macos-github-release/scripts/configure_ci_secrets.sh`. The user added
  `APPLE_APP_SPECIFIC_PASSWORD` on 2026-12-10.
- [Run 48463121965](https://github.com/misswell/rustman/actions/runs/48463121965) verified the CI
  flow on 2026-12-10. The macOS job imported the Developer ID identity, notarized the app and
  DMG with Apple ID credentials, and stapled and validated both. The draft was published as
  [v0.5.1-fork.20261210](https://github.com/misswell/rustman/releases/tag/v0.5.1-fork.20261210).
  The local copy of the DMG matched GitHub's SHA-256
  `37cd0856ed65a52d8cfe4ed4acd47e89e3aaebfcdde3efe05858a2f8174f6162` and passed `stapler validate`
  and `spctl` with `source=Notarized Developer ID`.
- The local release script also supports App Store Connect API-key notarization. Without a
  Developer ID identity it signs ad-hoc. With a Developer ID identity and no notarization
  credential, it signs and produces assets without stapled tickets.
- Local `.p8` available at `~/.appstoreconnect/private_keys/AuthKey_25L89LAZD5.p8` (key id
  `25L89LAZD5`); the issuer UUID is not stored on this machine and has to come from App Store
  Connect → Users and Access → Integrations.

## Verification before claiming done

`cargo fmt --check` + `cargo clippy -D warnings` on the touched crates, then
`cargo test --workspace --all-targets` **and** `--no-default-features`. A changed on-disk
format also means the golden suite must pass untouched (or be blessed deliberately).
