# macOS signing and notarization

Rustman releases use the local Developer ID certificate and a local notarization
credential. No `.p8` file, certificate private key, password or token is stored
in the repository or sent to GitHub.

## Credentials

The signing identity is:

```text
Developer ID Application: Guofeng Liu (U8U443D7ZL)
```

The machine's shared App Store Connect login is the notarization fallback used
by the release script. Other supported sources are a working `notarytool`
keychain profile, an App Store Connect API key passed through environment
variables, or Apple ID plus an app-specific password. Verify a credential live
before using it; a profile name is not proof that the profile still works.

Do not print credential values. Do not export the private key unless a future
GitHub Actions signing path has been explicitly approved.

## Local release flow

Run the script from the repository root:

```bash
RUSTMAN_VERSION=0.5.1-fork.20261209 ./scripts/release-macos.sh
```

It builds universal arm64/x86_64 binaries, creates `Rustman.app`, signs every
Mach-O binary and the app bundle with Hardened Runtime and a secure timestamp,
notarizes and staples the app, creates and notarizes the DMG, then packages the
self-update archive and separate CLI/MCP archives. Outputs go to
`dist/macos/`.

The script refuses to continue when no Developer ID identity or no working
notarization credential is available. It verifies the signature, stapled
tickets and Gatekeeper acceptance before reporting success.

## GitHub release flow

Tag-push releases build Linux and Windows on GitHub Actions. The macOS job in
`.github/workflows/release.yml` also builds its own universal artifacts. For a
release that must be notarized locally, dispatch the workflow with
`draft: true`, wait for the CI assets, then replace the four macOS assets with
the output of `scripts/release-macos.sh`.

After replacing the DMG, app tarball, CLI tarball and MCP tarball, regenerate
the release `SHA256SUMS` from all assets and only then publish the draft. Verify
the tag SHA, workflow run, every expected asset, the checksums, the Developer ID
authority, `stapler validate` and `spctl` acceptance.

If signing inside Actions is requested later, the six MacPilot/DevSweep-style
secrets are the known convention:

```text
APPLE_CERTIFICATE_P12
APPLE_CERTIFICATE_PASSWORD
APPLE_DEVELOPER_ID
APPLE_TEAM_ID
APPLE_ID
APPLE_APP_SPECIFIC_PASSWORD
```

They are not configured on `misswell/rustman` today. Adding them is a separate
credential-distribution decision, not part of the local release script.
