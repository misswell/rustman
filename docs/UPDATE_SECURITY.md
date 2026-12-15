# RustmanX update security

## What the updater enforces today

The in-app updater uses [misswell/rustman releases](https://github.com/misswell/rustman/releases).
Settings → About and the install tooltip show this repository and the SHA-256 check.
Builds without `self-update` omit the updater.

1. The release list comes from `https://api.github.com/repos/misswell/rustman/releases?per_page=30`.
   The client rejects API redirects. Only this request can carry `RUSTMANX_GITHUB_TOKEN`.
   The former `RUSTMANX_UPDATE_REPO` override has no effect. Staging repositories need a
   separate build with their own trust configuration.
2. The latest non-draft release, including prereleases, must be newer than the running
   version. Both the platform archive and `SHA256SUMS` must have the exact URL
   `https://github.com/misswell/rustman/releases/download/<tag>/<filename>`.
   The tag must be a single version segment. The archive name must match the release
   workflow's platform, architecture and extension exactly.
3. Each download may follow up to ten redirects. Each target must be an absolute HTTPS
   URL on `release-assets.githubusercontent.com` or `objects.githubusercontent.com`
   on port 443, without credentials or a fragment. Signed query strings are allowed.
   A storage URL cannot be the starting URL. The final response must be HTTP 200.
   A change to GitHub's storage domains requires review before adding a host.
4. The updater reads the checksum list first (64 KiB maximum). It requires exactly one
   entry for the selected archive with 64 hexadecimal digits. It hashes the downloaded
   bytes (256 MiB maximum) and refuses to extract or replace anything on mismatch.
   A release published before its checksum list is available will fail the check.
   Check again once the release job finishes.
5. Inside a signed macOS `.app` bundle the selected asset is the release DMG, not
   the binary tar.gz. After checksum verification the DMG is mounted read-only in a
   private temporary directory and the single `.app` is copied with `ditto` next to
   the running bundle. The staged copy must pass `codesign --verify --deep --strict`,
   Gatekeeper's `spctl --assess --type execute`, and have the same `TeamIdentifier`
   as the running app before the old bundle is renamed aside and the staged
   bundle is moved into place. A read-only destination or an ad-hoc/mismatched
   running identity falls back to the manual DMG message.
   The relaunch uses `/usr/bin/open -n` on the bundle so LaunchServices starts the
   signed app normally.

### Network configuration

By default reqwest uses its system and environment proxy settings, including
`HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` where supported. Set `RUSTMANX_UPDATE_PROXY`
to an explicit HTTP, HTTPS or SOCKS proxy URL to override proxy selection for updates.
The override honors `NO_PROXY`. An empty value uses the defaults. An invalid explicit
URL fails the update. The updater never searches local ports or retries through a
public mirror. A network failure can be retried from Settings → About.

### Remaining trust

SHA-256 detects a damaged archive or a substitution when the checksum list is intact.
Anyone able to replace both release assets can publish matching bytes and hashes.
The same risk applies to a compromised build pipeline or an interceptor trusted by
the machine's TLS configuration. Version comparison alone cannot detect a withheld
release. Platform code signing and macOS notarization do not authenticate the
cross-platform release list to this updater.

## Proposed independent signatures

**Status** — Design only. No update signing key, signature asset or verification step
is deployed by this change.

For this single channel, start with a detached [Ed25519 signature (RFC 8032)](https://www.rfc-editor.org/rfc/rfc8032)
over a small versioned manifest. Signing only the existing checksum file would leave
the tag and channel unbound, allowing a valid older file to be relabelled.

- **Trust root.** Embed the public verification key and its identifier in the client.
  Keep the private key outside the repository and ordinary build and upload jobs.
  An offline signer or isolated signing service should independently approve the
  release commit and artifact hashes. Automatically signing whatever is on GitHub
  would give a compromised publisher the same power as the signer.
- **Signed content.** Sign the exact bytes of `update-v1.json` with a RustmanX-specific
  domain prefix. Bind the product, repository, channel, tag, monotonic release number,
  expiration time, digest of `SHA256SUMS`, and each platform's filename, size and
  SHA-256 digest. Publish the manifest and detached signature with the final assets.
- **Verification.** Bound metadata sizes and verify the signature with a maintained
  implementation before trusting the manifest. Reject unknown keys, invalid signatures,
  duplicate fields, wrong targets, expired metadata and release numbers below the
  highest accepted one. Persist that number atomically. Require the manifest,
  checksum file and archive to agree before extraction. Never retry without signatures.
- **Rollout and recovery.** Publish and test signed metadata for all platforms first.
  Ship a trusted client with pinned keys and mandatory verification. Older clients
  still rely on the existing release channel for that first upgrade. Provide a
  separately authenticated installer for bootstrap and key compromise recovery.
  Rotate keys with an overlap release trusted by both old and new clients. Exercise
  missing signatures, altered bytes, replay, wrong platform, expiry and rotation in CI.

The single-key design retains a single point of compromise and depends on a reliable
clock and persistent local state. If independent signing roles, threshold approval
or recovery from compromised online keys become requirements, adopt
[The Update Framework](https://theupdateframework.io/docs/security/) and its metadata
model. That adds release infrastructure and ongoing metadata refresh work.
