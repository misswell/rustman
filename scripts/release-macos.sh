#!/usr/bin/env bash
set -euo pipefail

# Build, Developer ID sign, notarize, staple, and package the macOS release.
#
# The local Keychain is the signing authority. Notarization uses the first
# working credential source, in this order:
#
#   RUSTMAN_NOTARY_PROFILE     notarytool keychain profile
#   RUSTMAN_NOTARY_KEY_PATH    App Store Connect API key
#                            + RUSTMAN_NOTARY_KEY_ID and RUSTMAN_NOTARY_ISSUER_ID
#   asc notarization           the shared local App Store Connect login
#   APPLE_ID + APPLE_PASSWORD  Apple ID notarization + TEAM_ID
#
# No credential value is printed. Nothing here writes a private key into the
# repository or a release archive.

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

VERSION="${RUSTMAN_VERSION:-$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)}"
SHORT_VERSION="${VERSION%%-*}"
OUT="${RUSTMAN_MACOS_OUT:-$ROOT/dist/macos}"
APP="$OUT/Rustman.app"
ZIP="$OUT/Rustman-app-notarize.zip"
DMG="$OUT/Rustman-macos-universal.dmg"
TAR="$OUT/Rustman-macos-universal.tar.gz"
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
if [[ -z "$IDENTITY" ]]; then
  echo "no Developer ID Application identity found in the Keychain" >&2
  echo "set RUSTMAN_DEVELOPER_ID to the identity from:" >&2
  echo "  security find-identity -v -p codesigning" >&2
  exit 1
fi

echo "==> Version: $VERSION ($SHORT_VERSION)"
echo "==> Developer ID: $IDENTITY"

# The release tag carries the full version (for example 0.5.0-fork.20261209),
# while the source tree keeps the next clean semver. Build the same version CI
# would build, then put the source and lockfile back even if the build fails.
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
  echo "no working notarization credential" >&2
  echo "restore a notarytool profile, set an App Store Connect API key, or run: asc auth status" >&2
  exit 1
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

echo "==> Building universal binaries"
cargo build --release --target aarch64-apple-darwin \
  -p rustman -p rustman-cli -p rustman-mcp
cargo build --release --target x86_64-apple-darwin \
  -p rustman -p rustman-cli -p rustman-mcp

mkdir -p "$OUT"
lipo -create \
  target/aarch64-apple-darwin/release/rustman \
  target/x86_64-apple-darwin/release/rustman \
  -output "$OUT/rustman"
lipo -create \
  target/aarch64-apple-darwin/release/rustman-cli \
  target/x86_64-apple-darwin/release/rustman-cli \
  -output "$OUT/rustman-cli"
lipo -create \
  target/aarch64-apple-darwin/release/rustman-mcp \
  target/x86_64-apple-darwin/release/rustman-mcp \
  -output "$OUT/rustman-mcp"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$OUT/AppIcon.iconset"
cp "$OUT/rustman" "$APP/Contents/MacOS/rustman"
cp "$OUT/rustman-mcp" "$APP/Contents/MacOS/rustman-mcp"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>rustman</string>
  <key>CFBundleIdentifier</key>
  <string>com.animeshchaudhri.rustman</string>
  <key>CFBundleName</key>
  <string>Rustman</string>
  <key>CFBundleDisplayName</key>
  <string>Rustman</string>
  <key>CFBundleVersion</key>
  <string>$SHORT_VERSION</string>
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

echo "==> Signing with Developer ID"
for binary in \
  "$APP/Contents/MacOS/rustman-mcp" \
  "$APP/Contents/MacOS/rustman" \
  "$OUT/rustman-cli" \
  "$OUT/rustman-mcp" \
  "$OUT/rustman"; do
  codesign --force --options runtime --timestamp --sign "$IDENTITY" "$binary"
done
codesign --force --options runtime --timestamp --sign "$IDENTITY" "$APP"
codesign --verify --deep --strict --verbose=2 "$APP"

echo "==> Notarizing the app"
rm -f "$ZIP"
ditto -c -k --sequesterRsrc --keepParent "$APP" "$ZIP"
submit "$ZIP"
xcrun stapler staple "$APP"
xcrun stapler validate "$APP"

echo "==> Building and notarizing the DMG"
rm -f "$DMG"
hdiutil create -quiet -volname "Rustman $SHORT_VERSION" -srcfolder "$APP" \
  -ov -format UDZO "$DMG"
codesign --force --timestamp --sign "$IDENTITY" "$DMG"
submit "$DMG"
xcrun stapler staple "$DMG"
xcrun stapler validate "$DMG"

echo "==> Packaging signed binaries for the updater"
rm -f "$TAR" "$CLI_TAR" "$MCP_TAR"
tar czf "$TAR" -C "$OUT" rustman rustman-mcp
tar czf "$CLI_TAR" -C "$OUT" rustman-cli
tar czf "$MCP_TAR" -C "$OUT" rustman-mcp

echo "==> Verifying the artifacts a user will download"
codesign --verify --deep --strict "$APP"
xcrun stapler validate "$APP"
xcrun stapler validate "$DMG"
spctl --assess --type execute --verbose "$APP"
spctl --assess --type open --context context:primary-signature --verbose "$DMG"

(
  cd "$OUT"
  shasum -a 256 "$(basename "$DMG")" "$(basename "$TAR")" \
    "$(basename "$CLI_TAR")" "$(basename "$MCP_TAR")" > "$(basename "$SUMS")"
)

echo "Done. Signed and notarized artifacts:"
printf '  %s\n' "$APP" "$DMG" "$TAR" "$CLI_TAR" "$MCP_TAR" "$SUMS"
