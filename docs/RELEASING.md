# macOS signing and notarization

GitHub Actions builds, signs and notarizes RustmanX macOS releases for
`misswell/rustman`. The local release script provides a fallback using
credentials from the developer's Mac. Keep credential values out of the
repository, release assets and logs.

## GitHub release flow

The [Release workflow](../.github/workflows/release.yml) builds all platforms
for a stable release: macOS universal, Linux x86_64/aarch64 and Windows
x86_64/aarch64 assets on a non-beta tag push or manual dispatch. Beta versions
(a version containing `-beta.`) build only the macOS assets — the app DMG,
app archive, CLI, MCP and `SHA256SUMS` — which is everything the macOS
in-app updater needs; Linux and Windows jobs are skipped for betas. The macOS
job imports the Developer ID certificate into a temporary Keychain and runs
`scripts/release-macos.sh`. Dispatch with `draft: true` to verify the uploaded
assets before publishing.

For a beta, dispatch from the release commit's branch with a version such as
`0.5.2-beta.1` and `draft: true`. Verify the draft's commit, checksums, and
macOS tickets before publishing it as a GitHub prerelease. Publishing the
draft creates the beta tag without triggering a second build. The updater
selects the newest published tag, so a published prerelease is offered to
existing builds that contain this updater version.

The six Actions secrets for Developer ID signing and Apple ID notarization
were configured on December 10, 2026.

```text
APPLE_CERTIFICATE_P12
APPLE_CERTIFICATE_PASSWORD
APPLE_DEVELOPER_ID
APPLE_TEAM_ID
APPLE_ID
APPLE_APP_SPECIFIC_PASSWORD
```

The certificate secret contains a base64-encoded single-identity `.p12`. The
first five secrets were set with the `macos-github-release` skill's
`configure_ci_secrets.sh`. The user added `APPLE_APP_SPECIFIC_PASSWORD` directly
in Actions Secrets.

If all three optional secrets `APPLE_API_KEY`, `APPLE_API_KEY_ID`, and
`APPLE_API_ISSUER` are configured, CI uses the API key for notarization. The
key secret contains the base64-encoded `.p8` file.

[Release run 48463121965](https://github.com/misswell/rustman/actions/runs/48463121965)
signed the app and DMG with Developer ID, obtained Apple's approval for both,
and stapled both tickets. The draft was then published as
[v0.5.1-fork.20261210](https://github.com/misswell/rustman/releases/tag/v0.5.1-fork.20261210).
The downloaded DMG matched GitHub's SHA-256
`37cd0856ed65a52d8cfe4ed4acd47e89e3aaebfcdde3efe05858a2f8174f6162`,
passed `xcrun stapler validate`, and returned
`accepted` with `source=Notarized Developer ID` from Gatekeeper.

## Local release flow

The signing identity on the developer's Mac is

```text
Developer ID Application: Guofeng Liu (U8U443D7ZL)
```

Run from the repository root with the version for the release:

```bash
RUSTMAN_NOTARY_PROFILE=agentspace-notary RUSTMAN_VERSION=0.5.1-fork.20261210 ./scripts/release-macos.sh
```

The script checks the selected Keychain profile with `notarytool history`
before relying on it. It also supports an App Store Connect API key
(`RUSTMAN_NOTARY_KEY_PATH`, `RUSTMAN_NOTARY_KEY_ID`, `RUSTMAN_NOTARY_ISSUER_ID`),
the shared local `asc` login, or Apple ID credentials.

The script builds universal arm64/x86_64 binaries and creates `RustmanX.app`.
With the Developer ID identity and a working notarization credential, it
signs with Hardened Runtime and a secure timestamp, notarizes and staples the
app and DMG, then verifies the tickets and Gatekeeper acceptance. Outputs go
to `dist/macos/`, including the self-update archive, CLI archive, MCP archive
and `SHA256SUMS-macos`.

Without a Developer ID identity, the script produces ad-hoc signed assets.
With a Developer ID identity and no notarization credential, it signs the
assets and skips notarization.

If a draft needs locally notarized assets, replace the DMG, app tarball, CLI
tarball and MCP tarball with the local outputs. Regenerate the release's
`SHA256SUMS` from all assets, then verify the tag SHA, workflow run, expected
assets, checksums, Developer ID signature, stapled tickets and Gatekeeper
acceptance before publishing.
