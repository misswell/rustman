# ADR: Encrypted Cookie Jar storage

**Status:** accepted and implemented for the shared HTTP Cookie Jar.

## Context

Rustman previously serialized its Cookie Jar to the session JSON field
`http_cookies_json`. Cookie values could therefore appear in clear text in
SQLite pages, WAL files, backups and logs that copied the session. The GUI,
CLI and MCP all need to read and update the same jar, and a failed key-store
lookup must not silently turn a saved jar into an empty one.

## Decision

Cookie Jar contents use a versioned AES-256-GCM envelope. Rustman generates a
random 32-byte key once and stores it only in the operating system credential
store. Every encryption generates a fresh random 96-bit nonce. The envelope
records its version, algorithm, random key identifier, nonce and authenticated
ciphertext, with the Rustman Cookie Jar namespace and key identifier bound as
associated data.

The encrypted envelope lives in a separate SQLite `secure_blobs` row. Session
autosaves stop writing Cookie plaintext. Normal saves update the secure row
without rewriting unrelated session data. Schema migration 7 creates the row,
so older builds open the workspace read-only rather than overwriting it.

The operating-system stores are macOS Keychain, Windows Credential Manager and
the existing keyring backends available on Linux. Native keyring tests are
ignored by default. Automated tests use an injected in-memory secret-store.

Verification status on 2026-12-14:

| Platform | Evidence | Status |
| --- | --- | --- |
| macOS arm64 | ignored native round-trip test executed against the unlocked Keychain; set, read and delete passed | Verified |
| Windows x64 / arm64 | compilation and release CI may cover the code path; no live Credential Manager run in this workspace | Unverified |
| Linux x64 / arm64 | compilation and release CI may cover the code path; no live Secret Service session with an unlocked collection in this workspace | Unverified |

Compilation is not accepted as native credential-store proof. The Windows and
Linux rows stay unverified until the platform jobs run the ignored round-trip
test against a real credential service.

Legacy `http_cookies_json` values remain readable. When a writable workspace,
the OS key store and encryption are all available, Rustman encrypts the legacy
jar, writes the secure row and removes the legacy session field in one SQLite
transaction. A failed migration leaves the old value untouched. After migration
the app requests a WAL checkpoint and bounded `VACUUM` so the old plaintext does
not remain in ordinary SQLite free pages or the active WAL. External backups
and storage-layer copies remain outside that guarantee.

Encrypted data fails closed when its key is missing, the credential store is
unavailable, authentication fails or the envelope is unsupported. A new
workspace may use an explicit memory-only jar when secure storage is
unavailable, but this mode never writes Cookie plaintext. An explicit reset
operation may delete the key and encrypted row. Ordinary “clear cookies”
writes an encrypted empty jar and retains the key.

The desktop shell keeps the normal persistent workspace open when an existing
encrypted jar cannot be unlocked. It displays an explicit warning and uses an
empty in-memory jar for that session. The secure SQLite row and OS key remain
untouched, so a later successful unlock can recover the jar and this fallback
never writes plaintext or replaces the saved envelope. CLI and headless entry
points keep their strict fail-closed behavior.

## Consequences

The database, its backups and an offline copy no longer expose Cookie values
directly. A process running as the unlocked desktop user can still request the
key from the OS store, so this protects data at rest rather than isolating
against a fully compromised account.

Keyring access and cryptography run outside the Iced update loop. GUI, CLI and
MCP consume the same service-level loader and persistence path. CLI headless
environments without a usable key store must say that Cookies are memory-only
or refuse to open an existing encrypted jar.

Automated tests cover envelope tampering, unsupported versions, missing keys,
legacy migration, failed migration rollback and plaintext absence from the
session and database bytes. Read-only and restart behavior are exercised
through the CLI and service paths. Native credential-store round trips remain
ignored tests because they require an unlocked desktop session.

Cookie URL matching is performed by the shared native store for domain, path,
expiry and scheme. Rustman deliberately interprets `Secure` more strictly than
the upstream store's loopback exception: a Secure Cookie is sent only when the
request scheme is exactly `https`. It is never sent to `http://127.0.0.1` or
`http://localhost`. The same strict provider is used by ordinary reqwest
requests and NTLM. Postman script views receive the native URL-selected Cookie
set, and `pm.sendRequest` no longer copies a JavaScript-computed Cookie header.

Script-created cookies use the same structured native insertion path. The
mutation carries Secure, HttpOnly, HostOnly or Domain scope, Path,
expiry/session lifetime and SameSite. The service rejects a Secure creation
from an HTTP URL and a persistent cookie without an expiry. Unset and clear
select identities through the native URL matcher, so an HTTP clear cannot
remove an HTTPS-only Secure cookie, a subdomain URL cannot remove a host-only
parent cookie, and path mismatches remain untouched.

Cookie insertion never treats a rejected write as success. The native
`CookieStore::insert` result is propagated as a typed error, and successful
`Inserted`, `UpdatedExisting` and `ExpiredExisting` outcomes are checked
against the store after the mutation. An expiry returns the removed Cookie's
record. Rustman ships an offline Public Suffix List and configures the shared
store with it, so an invalid Domain or a public suffix is rejected before a
script reports a successful Cookie write.
