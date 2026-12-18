#!/usr/bin/env bash
set -euo pipefail

# Build, sign, package the macOS release as RustmanX.
#
# Signing is Developer ID when an identity is available — the local Keychain,
# or `RUSTMAN_DEVELOPER_ID` — and ad-hoc otherwise, so a machine without the
# certificate still produces runnable artifacts. Notarization runs only for a
# Developer ID build, using the first working credential source, in this order:
#
#   RUSTMAN_NOTARY_PROFILE     notarytool keychain profile
#   RUSTMAN_NOTARY_KEY_PATH    App Store Connect API key
#                            + RUSTMAN_NOTARY_KEY_ID and RUSTMAN_NOTARY_ISSUER_ID
#   asc notarization           the shared local App Store Connect login
#   APPLE_ID + APPLE_PASSWORD  Apple ID notarization + TEAM_ID
#
# No credential value is printed. Nothing here writes a private key into the
# repository or a release archive.
#
# Artifacts, all named the way the release workflow and the in-app updater
# expect them: RustmanX.app, RustmanX-macos-universal.{dmg,tar.gz}, the CLI and
# MCP tarballs, and SHA256SUMS-macos.

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

VERSION="${RUSTMAN_VERSION:-$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)}"
SHORT_VERSION="${VERSION%%-*}"
OUT="${RUSTMAN_MACOS_OUT:-$ROOT/dist/macos}"
APP="$OUT/RustmanX.app"
ZIP="$OUT/RustmanX-app-notarize.zip"
DMG="$OUT/RustmanX-macos-universal.dmg"
TAR="$OUT/RustmanX-macos-universal.tar.gz"
CLI_TAR="$OUT/rustman-cli-universal-macos.tar.gz"
MCP_TAR="$OUT/rustman-mcp-universal-macos.tar.gz"
SUMS="$OUT/SHA256SUMS-macos"

IDENTITY="${RUSTMAN_DEVELOPER_ID:-}"
if [[ -z "$IDENTITY" ]]; then
  IDENTITY="$(
    security find-identity -v -p codesigning 2>/dev/null \
      | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' \
      | head -1
  )"
fi
if [[ -n "$IDENTITY" ]]; then
  SIGNING="developer-id"
else
  SIGNING="adhoc"
fi

echo "==> Version: $VERSION ($SHORT_VERSION)"
if [[ "$SIGNING" == "developer-id" ]]; then
  echo "==> Developer ID: $IDENTITY"
else
  echo "==> No Developer ID Application identity: signing ad-hoc, not notarizing"
fi

# The release tag carries the full version (for example 0.5.1-fork.20261209.2),
# while the source tree keeps the clean semver. Build the same version CI would
# build, then put the source and lockfile back even if the build fails.
VERSION_BACKUP="$(mktemp -d)"
cp Cargo.toml Cargo.lock "$VERSION_BACKUP/"
restore_version_files() {
  cp "$VERSION_BACKUP/Cargo.toml" "$VERSION_BACKUP/Cargo.lock" .
  rm -rf "$VERSION_BACKUP"
}
trap restore_version_files EXIT
sed -i '' "s/^version = \".*\"/version = \"$VERSION\"/" Cargo.toml

notary_mode=""
notary_profile=""
notary_key_path=""
notary_key_id=""
notary_issuer_id=""
apple_id=""
apple_password=""
team_id=""

if [[ "$SIGNING" == "developer-id" ]]; then
  if [[ -n "${RUSTMAN_NOTARY_PROFILE:-}" ]] \
    && xcrun notarytool history --keychain-profile "$RUSTMAN_NOTARY_PROFILE" >/dev/null 2>&1; then
    notary_mode="profile"
    notary_profile="$RUSTMAN_NOTARY_PROFILE"
  elif [[ -n "${RUSTMAN_NOTARY_KEY_PATH:-}" ]]; then
    notary_mode="key"
    notary_key_path="$RUSTMAN_NOTARY_KEY_PATH"
    notary_key_id="${RUSTMAN_NOTARY_KEY_ID:?set RUSTMAN_NOTARY_KEY_ID with RUSTMAN_NOTARY_KEY_PATH}"
    notary_issuer_id="${RUSTMAN_NOTARY_ISSUER_ID:?set RUSTMAN_NOTARY_ISSUER_ID with RUSTMAN_NOTARY_KEY_PATH}"
  elif asc notarization list --limit 1 >/dev/null 2>&1; then
    notary_mode="asc"
  elif [[ -n "${APPLE_ID:-}" && -n "${APPLE_PASSWORD:-}" && -n "${TEAM_ID:-}" ]]; then
    notary_mode="apple-id"
    apple_id="$APPLE_ID"
    apple_password="$APPLE_PASSWORD"
    team_id="$TEAM_ID"
  else
    echo "==> No notarization credential: shipping the Developer ID build without a staple"
  fi
fi

submit() {
  local file="$1"
  case "$notary_mode" in
    profile)
      xcrun notarytool submit "$file" --keychain-profile "$notary_profile" --wait
      ;;
    key)
      xcrun notarytool submit "$file" \
        --key "$notary_key_path" --key-id "$notary_key_id" \
        --issuer "$notary_issuer_id" --wait
      ;;
    asc)
      asc notarization submit --file "$file" --wait
      ;;
    apple-id)
      xcrun notarytool submit "$file" \
        --apple-id "$apple_id" --password "$apple_password" \
        --team-id "$team_id" --wait
      ;;
  esac
}

# libgit2's build finds the build machine's Homebrew zlib and records
# `/usr/local/lib/libz.1.dylib` (or the /opt/homebrew twin) in the binary. On
# a user's Mac that path holds a differently-signed zlib, and dyld refuses to
# map it into a hardened process ("different Team IDs"), so the app died at
# launch before it drew a window. Point the reference at the OS's own zlib,
# which is platform-signed and always loadable.
relink_system_zlib() {
  local binary="$1"
  local brew
  for brew in /usr/local/lib/libz.1.dylib /opt/homebrew/lib/libz.1.dylib; do
    if /usr/bin/otool -L "$binary" | grep -q "$brew"; then
      /usr/bin/install_name_tool -change "$brew" /usr/lib/libz.1.dylib "$binary"
    fi
  done
}

# A distribution build must not depend on the build machine: fail here, before
# anything is packaged, rather than ship a binary that only runs where it was
# built.
verify_system_only() {
  local binary="$1"
  local deps
  # A universal binary prints one `path (architecture ...):` header per slice
  # before its dependencies, so only lines whose first field is an absolute
  # path are dependencies.
  deps="$(/usr/bin/otool -L "$binary" \
    | awk 'substr($0, 1, 1) == "\t" {print $1}' \
    | grep -v -E '^(/usr/lib/|/System/Library/)' || true)"
  if [[ -n "$deps" ]]; then
    echo "error: $binary links libraries that only exist on the build machine:" >&2
    echo "$deps" >&2
    exit 1
  fi
}

echo "==> Building universal binaries"
cargo build --release --target aarch64-apple-darwin \
  -p rustman -p rustman-cli -p rustman-mcp
cargo build --release --target x86_64-apple-darwin \
  -p rustman -p rustman-cli -p rustman-mcp

mkdir -p "$OUT"
# The app binary is built as `rustman` (the Cargo target) and shipped as
# `rustmanx`: its own name is what keeps a side-by-side install, and its own
# self-update, away from Rustman's binary.
lipo -create \
  target/aarch64-apple-darwin/release/rustman \
  target/x86_64-apple-darwin/release/rustman \
  -output "$OUT/rustmanx"
lipo -create \
  target/aarch64-apple-darwin/release/rustman-cli \
  target/x86_64-apple-darwin/release/rustman-cli \
  -output "$OUT/rustman-cli"
lipo -create \
  target/aarch64-apple-darwin/release/rustman-mcp \
  target/x86_64-apple-darwin/release/rustman-mcp \
  -output "$OUT/rustman-mcp"

# Both slices must carry the patched version. A stale slice (the arm64
# binary of beta.37 still reported the base 0.5.2) makes the updater treat the
# running build as newer than every later beta, so it never offers an update.
verify_embedded_version() {
  local binary="$1"
  local tmp
  tmp="$(mktemp -d)"
  for arch in arm64 x86_64; do
    lipo -thin "$arch" "$binary" -output "$tmp/$arch"
    if ! LC_ALL=C grep -a -q -F -- "$VERSION" "$tmp/$arch"; then
      echo "error: $binary ($arch) does not embed version $VERSION" >&2
      rm -rf "$tmp"
      exit 1
    fi
  done
  rm -rf "$tmp"
}

for binary in "$OUT/rustmanx" "$OUT/rustman-cli" "$OUT/rustman-mcp"; do
  relink_system_zlib "$binary"
  verify_system_only "$binary"
  verify_embedded_version "$binary"
done

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$OUT/AppIcon.iconset"
cp "$OUT/rustmanx" "$APP/Contents/MacOS/rustmanx"
cp "$OUT/rustman-mcp" "$APP/Contents/MacOS/rustman-mcp"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>rustmanx</string>
  <key>CFBundleIdentifier</key>
  <string>io.github.misswell.rustmanx</string>
  <key>CFBundleName</key>
  <string>RustmanX</string>
  <key>CFBundleDisplayName</key>
  <string>RustmanX</string>
  <key>CFBundleVersion</key>
  <string>$VERSION</string>
  <key>CFBundleShortVersionString</key>
  <string>$SHORT_VERSION</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>LSMinimumSystemVersion</key>
  <string>11.0</string>
</dict>
</plist>
EOF

sips -z 16 16 public/icon.png --out "$OUT/AppIcon.iconset/icon_16x16.png" >/dev/null
sips -z 32 32 public/icon.png --out "$OUT/AppIcon.iconset/icon_16x16@2x.png" >/dev/null
sips -z 32 32 public/icon.png --out "$OUT/AppIcon.iconset/icon_32x32.png" >/dev/null
sips -z 64 64 public/icon.png --out "$OUT/AppIcon.iconset/icon_32x32@2x.png" >/dev/null
sips -z 128 128 public/icon.png --out "$OUT/AppIcon.iconset/icon_128x128.png" >/dev/null
sips -z 256 256 public/icon.png --out "$OUT/AppIcon.iconset/icon_128x128@2x.png" >/dev/null
sips -z 256 256 public/icon.png --out "$OUT/AppIcon.iconset/icon_256x256.png" >/dev/null
sips -z 512 512 public/icon.png --out "$OUT/AppIcon.iconset/icon_256x256@2x.png" >/dev/null
sips -z 512 512 public/icon.png --out "$OUT/AppIcon.iconset/icon_512x512.png" >/dev/null
sips -z 1024 1024 public/icon.png --out "$OUT/AppIcon.iconset/icon_512x512@2x.png" >/dev/null
iconutil -c icns "$OUT/AppIcon.iconset" -o "$APP/Contents/Resources/AppIcon.icns"

sign() {
  local target="$1"
  if [[ "$SIGNING" == "developer-id" ]]; then
    codesign --force --options runtime --timestamp --sign "$IDENTITY" "$target"
  else
    codesign --force --sign - "$target"
  fi
}

echo "==> Signing ($SIGNING)"
for binary in \
  "$APP/Contents/MacOS/rustman-mcp" \
  "$APP/Contents/MacOS/rustmanx" \
  "$OUT/rustman-cli" \
  "$OUT/rustman-mcp" \
  "$OUT/rustmanx"; do
  sign "$binary"
done
sign "$APP"
codesign --verify --deep --strict "$APP"

if [[ -n "$notary_mode" ]]; then
  echo "==> Notarizing the app ($notary_mode)"
  rm -f "$ZIP"
  ditto -c -k --sequesterRsrc --keepParent "$APP" "$ZIP"
  submit "$ZIP"
  xcrun stapler staple "$APP"
  xcrun stapler validate "$APP"
fi

echo "==> Building the DMG"
rm -f "$DMG"
hdiutil create -quiet -volname "RustmanX $SHORT_VERSION" -srcfolder "$APP" \
  -ov -format UDZO "$DMG"
sign "$DMG"
if [[ -n "$notary_mode" ]]; then
  submit "$DMG"
  xcrun stapler staple "$DMG"
  xcrun stapler validate "$DMG"
fi

echo "==> Packaging the binaries for the in-app updater"
rm -f "$TAR" "$CLI_TAR" "$MCP_TAR"
tar czf "$TAR" -C "$OUT" rustmanx rustman-mcp
tar czf "$CLI_TAR" -C "$OUT" rustman-cli
tar czf "$MCP_TAR" -C "$OUT" rustman-mcp

echo "==> Verifying the artifacts a user will download"
codesign --verify --deep --strict "$APP"
if [[ -n "$notary_mode" ]]; then
  xcrun stapler validate "$APP"
  xcrun stapler validate "$DMG"
  spctl --assess --type execute --verbose "$APP"
  spctl --assess --type open --context context:primary-signature --verbose "$DMG"
fi

(
  cd "$OUT"
  shasum -a 256 "$(basename "$DMG")" "$(basename "$TAR")" \
    "$(basename "$CLI_TAR")" "$(basename "$MCP_TAR")" > "$(basename "$SUMS")"
)

echo "Done ($SIGNING${notary_mode:+, notarized $notary_mode}). Artifacts:"
printf '  %s\n' "$APP" "$DMG" "$TAR" "$CLI_TAR" "$MCP_TAR" "$SUMS"
